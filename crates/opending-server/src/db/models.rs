//! Server persistence models complementing [`opending_core`] domain entities.

use std::{collections::BTreeMap, str::FromStr};

use opending_core::{
    ActorId, ActorType, AreaId, OpId, OrderEntry, ProjectId, ShareRole, ShareScope, Tag, TagId,
    Task, TaskId, Timestamp, UserId,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::error::DbError;

// ============================================================================
// Users & Auth
// ============================================================================

/// Server-wide user privilege level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserRole {
    /// Instance administrator.
    Admin,
    /// Standard workspace user.
    #[default]
    Member,
}

impl UserRole {
    /// Returns the database representation string.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Member => "member",
        }
    }
}

impl FromStr for UserRole {
    type Err = DbError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "admin" => Ok(Self::Admin),
            "member" => Ok(Self::Member),
            other => Err(DbError::Query(format!("invalid user role '{other}'"))),
        }
    }
}

/// Persisted user account record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    /// Unique user identifier.
    pub id: UserId,
    /// Lowercase unique email address.
    pub email: String,
    /// Unique username handle.
    pub username: String,
    /// Human-readable display name.
    pub display_name: String,
    /// Optional password hash (e.g. Argon2id PHC string; `None` for OIDC-only accounts).
    pub password_hash: Option<String>,
    /// Instance role (`admin` or `member`).
    pub role: UserRole,
    /// Optional account disablement timestamp (UTC epoch ms).
    pub disabled_at: Option<Timestamp>,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}

/// Active or revoked browser/API session bound to a [`User`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSession {
    /// Unique session identifier.
    pub id: Uuid,
    /// Owning user identifier.
    pub user_id: UserId,
    /// Hash of the bearer/cookie session secret.
    pub token_hash: String,
    /// Optional client user-agent string.
    pub user_agent: Option<String>,
    /// Optional client IP address.
    pub ip_address: Option<String>,
    /// Expiration instant (UTC epoch ms).
    pub expires_at: Timestamp,
    /// Revocation instant (UTC epoch ms), if revoked.
    pub revoked_at: Option<Timestamp>,
    /// Last activity instant (UTC epoch ms).
    pub last_used_at: Timestamp,
    /// Creation instant (UTC epoch ms).
    pub created_at: Timestamp,
}

/// External OpenID Connect identity linked to a [`User`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OidcIdentity {
    /// Unique link identifier.
    pub id: Uuid,
    /// Linked OpenDing user identifier.
    pub user_id: UserId,
    /// OIDC provider slug or issuer identifier.
    pub provider: String,
    /// Provider-scoped `sub` claim.
    pub subject: String,
    /// Optional email reported by the OIDC provider.
    pub email: Option<String>,
    /// Creation instant (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification instant (UTC epoch ms).
    pub updated_at: Timestamp,
}

/// Scoped Personal Access Token (PAT) for REST API, CLI, and MCP automation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonalAccessToken {
    /// Unique token record identifier.
    pub id: Uuid,
    /// Owning user identifier.
    pub user_id: UserId,
    /// Human-readable label for the token.
    pub name: String,
    /// Non-secret prefix displayed in UI (e.g. `od_pat_abc123`).
    pub token_prefix: String,
    /// Cryptographic hash of the full token secret.
    pub token_hash: String,
    /// Granted permission scopes (e.g. `["tasks:read", "tasks:write"]`).
    pub scopes: Vec<String>,
    /// Optional expiration instant (UTC epoch ms).
    pub expires_at: Option<Timestamp>,
    /// Revocation instant (UTC epoch ms), if revoked.
    pub revoked_at: Option<Timestamp>,
    /// Last usage instant (UTC epoch ms).
    pub last_used_at: Option<Timestamp>,
    /// Creation instant (UTC epoch ms).
    pub created_at: Timestamp,
}

// ============================================================================
// Workspace Search & Tag Association
// ============================================================================

/// Entity type that can have tags attached via `item_tags`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaggedItemType {
    /// Area entity.
    Area,
    /// Project entity.
    Project,
    /// Task entity.
    Task,
}

impl TaggedItemType {
    /// Returns the database representation string.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Area => "area",
            Self::Project => "project",
            Self::Task => "task",
        }
    }
}

/// Persisted references to one tag, with each ID list sorted in ascending order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagReverseReferences {
    /// Tags whose direct parent is the queried tag.
    pub child_tag_ids: Vec<TagId>,
    /// Existing Areas with a direct association to the tag.
    pub area_ids: Vec<AreaId>,
    /// Existing Projects with a direct association to the tag, including Trash.
    pub project_ids: Vec<ProjectId>,
    /// Existing Tasks with a direct association to the tag, including Trash.
    pub task_ids: Vec<TaskId>,
    /// Manual position of the tag in its owner's [`opending_core::OrderContext::Tags`] context.
    pub order_entry: Option<OrderEntry>,
}

/// Ranked full-text task search result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskSearchHit {
    /// Matched task entity.
    pub task: Task,
    /// Backend-normalized relevance score (higher is more relevant).
    pub score: f64,
}

// ============================================================================
// Container Sharing & Invites
// ============================================================================

/// Reusable or single-use invite token for joining a shared Area or Project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareInvite {
    /// Unique invite identifier.
    pub id: Uuid,
    /// Shared container scope (`Area` or `Project`).
    pub scope: ShareScope,
    /// Role granted upon acceptance.
    pub role: ShareRole,
    /// Cryptographic hash of the invite token secret.
    pub token_hash: String,
    /// User who created the invite.
    pub created_by: UserId,
    /// Optional maximum number of acceptances (`None` = unlimited).
    pub max_uses: Option<u32>,
    /// Number of times this invite has been accepted.
    pub use_count: u32,
    /// Optional expiration instant (UTC epoch ms).
    pub expires_at: Option<Timestamp>,
    /// Optional revocation instant (UTC epoch ms).
    pub revoked_at: Option<Timestamp>,
    /// Creation instant (UTC epoch ms).
    pub created_at: Timestamp,
}

// ============================================================================
// Sync Op-Log, Field Clocks & Compaction Watermarks
// ============================================================================

/// Incoming sync operation to append idempotently to `sync_ops`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSyncOp {
    /// Globally unique idempotent operation ID (UUIDv7).
    pub op_id: OpId,
    /// Partition/authorization scope key (e.g. `user:<id>`, `area:<id>`, `project:<id>`).
    pub scope_key: String,
    /// Target entity kind (e.g. `"task"`, `"project"`, `"user_task_plan"`).
    pub entity_type: String,
    /// Target entity identifier string.
    pub entity_id: String,
    /// Emitting actor identifier.
    pub actor_id: ActorId,
    /// Actor classification (`human`, `agent`, or `integration`).
    pub actor_type: ActorType,
    /// Client-assigned HLC/wall timestamp (UTC epoch ms).
    pub client_timestamp: Timestamp,
    /// Serialized operation payload JSON.
    pub payload_json: String,
    /// Server receipt timestamp (UTC epoch ms).
    pub received_at: Timestamp,
}

/// Change to a tag's declared parent when it differs from the materialized projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagParentSourceChange {
    /// Retain the declared parent, including an explicit root (`None`).
    Set(Option<TagId>),
    /// Drop the override because a live tag's materialized parent is its declared parent again.
    Clear,
}

/// The already-authorized materialized and causal changes for one tag sync operation.
#[derive(Debug, Default)]
pub struct TagSyncPatch {
    /// Optional complete projection of the op's live tag. Absent for a late upsert to a deleted tag.
    pub upsert_tag: Option<Tag>,
    /// For a live deletion, the exact reverse references observed during authorization.
    /// Only these live associations may be removed; other tag links and fields are untouched.
    pub delete_tag: Option<TagReverseReferences>,
    /// Changed materialized parents of surviving tags; does not change their clocks or audit fields.
    pub projected_parents: BTreeMap<TagId, Option<TagId>>,
    /// Changes to sparse declared-parent overrides, for both live and deleted tags.
    pub parent_sources: BTreeMap<TagId, TagParentSourceChange>,
    /// Changed field clocks for the op's tag. `deleted` is the durable deletion stamp;
    /// do not duplicate it with a `__purged_at` clock.
    pub field_clocks: Vec<FieldClock>,
    /// Authorized scopes that must re-snapshot, using the op's assigned sequence as their watermark.
    /// Include the op's scope when its envelope must not be replayed (e.g. any DeleteTag).
    pub resync_scopes: Vec<String>,
}

impl TagSyncPatch {
    pub(super) fn target(owner_id: UserId, op: &NewSyncOp) -> Result<TagId, DbError> {
        if op.entity_type != "tag"
            || op.scope_key != format!("user:{owner_id}")
            || op.actor_id.as_uuid() != owner_id.as_uuid()
        {
            return Err(DbError::InvalidInput(
                "expected an owner-scoped tag op".into(),
            ));
        }
        op.entity_id
            .parse()
            .map_err(|_| DbError::InvalidInput("invalid tag op entity_id".into()))
    }

    pub(super) fn validate(&self, op: &NewSyncOp, tag_id: TagId) -> Result<(), DbError> {
        let id = tag_id.to_string();
        if self.upsert_tag.as_ref().is_some_and(|tag| tag.id != tag_id)
            || self.field_clocks.iter().any(|clock| {
                clock.entity_type != "tag"
                    || clock.entity_id != id
                    || clock.field_name == "__purged_at"
            })
            || self.resync_scopes.iter().any(|scope| {
                !matches!(scope.split_once(':'), Some(("user" | "project" | "area", id)) if Uuid::parse_str(id).is_ok())
            })
        {
            return Err(DbError::InvalidInput("invalid tag sync patch".into()));
        }
        if let Some(references) = &self.delete_tag
            && (self.upsert_tag.is_some()
                || !matches!(
                    self.parent_sources.get(&tag_id),
                    Some(TagParentSourceChange::Set(_))
                )
                || !self
                    .field_clocks
                    .iter()
                    .any(|clock| clock.field_name == "deleted")
                || !self.resync_scopes.contains(&op.scope_key)
                || self.projected_parents.contains_key(&tag_id)
                || self
                    .projected_parents
                    .values()
                    .any(|parent| *parent == Some(tag_id))
                || references
                    .child_tag_ids
                    .iter()
                    .any(|child| *child != tag_id && !self.projected_parents.contains_key(child)))
        {
            return Err(DbError::InvalidInput(
                "incomplete tag delete projection".into(),
            ));
        }
        Ok(())
    }
}

/// Persisted sync operation with server-assigned monotonic sequence number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncOpRecord {
    /// Monotonically increasing server sequence number.
    pub server_seq: i64,
    /// Globally unique idempotent operation ID.
    pub op_id: OpId,
    /// Scope partition key.
    pub scope_key: String,
    /// Target entity kind.
    pub entity_type: String,
    /// Target entity identifier string.
    pub entity_id: String,
    /// Emitting actor identifier.
    pub actor_id: ActorId,
    /// Actor classification.
    pub actor_type: ActorType,
    /// Client timestamp (UTC epoch ms).
    pub client_timestamp: Timestamp,
    /// Serialized operation payload JSON.
    pub payload_json: String,
    /// Server receipt timestamp (UTC epoch ms).
    pub received_at: Timestamp,
}

/// Outcome of appending an individual operation within a sync batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncOpStatus {
    /// Newly persisted operation.
    Applied,
    /// Already persisted earlier with the same `op_id` (strict idempotent no-op).
    Duplicate,
}

/// Per-operation result returned by [`crate::db::SyncOpRepo::append_sync_ops`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppendSyncOpResult {
    /// Operation identifier.
    pub op_id: OpId,
    /// Monotonic server sequence number (either newly assigned or previously persisted).
    pub server_seq: i64,
    /// Whether the operation was newly applied or deduplicated.
    pub status: SyncOpStatus,
}

/// Per-field Last-Write-Wins (LWW) clock entry keyed by `(entity_type, entity_id, field_name)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldClock {
    /// Target entity kind.
    pub entity_type: String,
    /// Target entity identifier string.
    pub entity_id: String,
    /// Field name governed by LWW merge semantics.
    pub field_name: String,
    /// Winning HLC timestamp (UTC epoch ms).
    pub hlc_timestamp: Timestamp,
    /// Tie-breaker actor identifier.
    pub actor_id: ActorId,
    /// Tie-breaker operation identifier.
    pub op_id: OpId,
}

/// Tombstone compaction watermark per sync scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionWatermark {
    /// Scope partition key.
    pub scope_key: String,
    /// Highest `server_seq` compacted/pruned for this scope.
    pub compacted_before_seq: i64,
    /// Last update instant (UTC epoch ms).
    pub updated_at: Timestamp,
}

// ============================================================================
// Integrations
// ============================================================================

/// Direction of a calendar feed integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarFeedDirection {
    /// Inbound read-only ICS/CalDAV subscription.
    Inbound,
    /// Outbound generated `.ics` feed served via secret token.
    Outbound,
}

impl CalendarFeedDirection {
    /// Returns the database representation string.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Inbound => "inbound",
            Self::Outbound => "outbound",
        }
    }
}

impl FromStr for CalendarFeedDirection {
    type Err = DbError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "inbound" => Ok(Self::Inbound),
            "outbound" => Ok(Self::Outbound),
            other => Err(DbError::Query(format!(
                "invalid calendar feed direction '{other}'"
            ))),
        }
    }
}

/// Persisted inbound or outbound calendar feed configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarFeed {
    /// Unique feed identifier.
    pub id: Uuid,
    /// Owning user identifier.
    pub user_id: UserId,
    /// Inbound subscription or outbound `.ics` feed.
    pub direction: CalendarFeedDirection,
    /// Display name.
    pub name: String,
    /// Remote subscription URL (for inbound feeds).
    pub source_url: Option<String>,
    /// Secret token hash (for outbound `.ics` feeds).
    pub token_hash: Option<String>,
    /// Whether polling/serving is active.
    pub enabled: bool,
    /// Optional HTTP ETag for conditional polling.
    pub etag: Option<String>,
    /// Last successful sync instant (UTC epoch ms).
    pub last_synced_at: Option<Timestamp>,
    /// Creation instant (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification instant (UTC epoch ms).
    pub updated_at: Timestamp,
}

/// Outbound HMAC-signed webhook endpoint registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Webhook {
    /// Unique webhook identifier.
    pub id: Uuid,
    /// Owning user identifier.
    pub user_id: UserId,
    /// Target HTTPS delivery URL.
    pub url: String,
    /// Per-endpoint HMAC signing secret.
    pub secret: String,
    /// Subscribed event types (e.g. `["task.created", "task.completed"]`).
    pub events: Vec<String>,
    /// Whether deliveries are enabled.
    pub enabled: bool,
    /// Creation instant (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification instant (UTC epoch ms).
    pub updated_at: Timestamp,
}

/// Delivery lifecycle state for an outbound webhook attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookDeliveryStatus {
    /// Queued or awaiting retry.
    #[default]
    Pending,
    /// Successfully acknowledged with 2xx status.
    Delivered,
    /// Permanently failed after exhausting retries.
    Failed,
}

impl WebhookDeliveryStatus {
    /// Returns the database representation string.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Delivered => "delivered",
            Self::Failed => "failed",
        }
    }
}

impl FromStr for WebhookDeliveryStatus {
    type Err = DbError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "delivered" => Ok(Self::Delivered),
            "failed" => Ok(Self::Failed),
            other => Err(DbError::Query(format!(
                "invalid webhook delivery status '{other}'"
            ))),
        }
    }
}

/// Persisted outbound webhook delivery attempt log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookDelivery {
    /// Unique delivery identifier.
    pub id: Uuid,
    /// Parent webhook identifier.
    pub webhook_id: Uuid,
    /// Event type name.
    pub event_type: String,
    /// Serialized JSON event payload.
    pub payload_json: String,
    /// Delivery status.
    pub status: WebhookDeliveryStatus,
    /// Number of HTTP attempts made so far.
    pub attempt_count: u32,
    /// Last HTTP response status code, if any.
    pub response_status: Option<u16>,
    /// Truncated last response body or error detail, if any.
    pub response_body: Option<String>,
    /// Next scheduled retry instant (UTC epoch ms).
    pub next_attempt_at: Option<Timestamp>,
    /// Instant when delivery succeeded (UTC epoch ms).
    pub delivered_at: Option<Timestamp>,
    /// Creation instant (UTC epoch ms).
    pub created_at: Timestamp,
}

/// Email-to-Inbox capture address configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailInbox {
    /// Unique email inbox record identifier.
    pub id: Uuid,
    /// Owning user identifier.
    pub user_id: UserId,
    /// Hash of the secret local-part token routing inbound emails to this user.
    pub address_token_hash: String,
    /// Human-readable label.
    pub label: String,
    /// Optional default project for captured emails (`None` routes to Inbox).
    pub target_project_id: Option<ProjectId>,
    /// Whether inbound email capture is enabled.
    pub enabled: bool,
    /// Creation instant (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification instant (UTC epoch ms).
    pub updated_at: Timestamp,
}
