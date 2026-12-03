//! Modular async repository traits implemented by both SQLite and PostgreSQL backends.

use std::{collections::BTreeMap, fmt};

use async_trait::async_trait;
use opending_core::{
    Area, AreaId, CalendarDate, ChecklistItem, ChecklistItemId, ExternalRef, ExternalRefId,
    Heading, HeadingId, OrderContext, OrderEntry, Project, ProjectId, Reminder, ReminderId,
    RepeatTemplate, RepeatTemplateId, ShareGrant, ShareScope, Tag, TagId, Task, TaskId, Timestamp,
    UserId, UserTaskPlan,
};
use uuid::Uuid;

use crate::db::error::DbResult;
use crate::db::models::{
    AppendSyncOpResult, CalendarFeed, CompactionWatermark, EmailInbox, FieldClock, NewSyncOp,
    OidcIdentity, PersonalAccessToken, ShareInvite, SyncOpRecord, TagReverseReferences,
    TagSyncPatch, TaggedItemType, TaskSearchHit, User, UserSession, Webhook, WebhookDelivery,
};

/// User accounts, sessions, OIDC links, and Personal Access Tokens.
#[async_trait]
pub trait UserRepo: Send + Sync {
    /// Creates a new user account. Returns [`crate::db::DbError::Conflict`] on duplicate email/username.
    async fn create_user(&self, user: &User) -> DbResult<()>;
    /// Updates an existing user's profile, password hash, role, or disabled status.
    async fn update_user(&self, user: &User) -> DbResult<()>;
    /// Fetches a user by primary ID.
    async fn get_user_by_id(&self, user_id: UserId) -> DbResult<Option<User>>;
    /// Fetches a user by email address (case-insensitive / normalized lowercase).
    async fn get_user_by_email(&self, email: &str) -> DbResult<Option<User>>;
    /// Fetches a user by unique username.
    async fn get_user_by_username(&self, username: &str) -> DbResult<Option<User>>;
    /// Lists all users ordered by creation timestamp.
    async fn list_users(&self) -> DbResult<Vec<User>>;
    /// Deletes a user account (cascades owned entities and sessions).
    async fn delete_user(&self, user_id: UserId) -> DbResult<bool>;

    /// Creates a new user session.
    async fn create_session(&self, session: &UserSession) -> DbResult<()>;
    /// Looks up a session by hashed token.
    async fn get_session_by_token_hash(&self, token_hash: &str) -> DbResult<Option<UserSession>>;
    /// Lists sessions belonging to a user.
    async fn list_user_sessions(&self, user_id: UserId) -> DbResult<Vec<UserSession>>;
    /// Updates `last_used_at` for an active session.
    async fn touch_session(&self, session_id: Uuid, used_at: Timestamp) -> DbResult<bool>;
    /// Marks a session as revoked.
    async fn revoke_session(&self, session_id: Uuid, revoked_at: Timestamp) -> DbResult<bool>;
    /// Revokes all active sessions for a user.
    async fn revoke_all_user_sessions(
        &self,
        user_id: UserId,
        revoked_at: Timestamp,
    ) -> DbResult<u64>;

    /// Links an OIDC identity to a user account.
    async fn create_oidc_identity(&self, identity: &OidcIdentity) -> DbResult<()>;
    /// Looks up an OIDC identity by `(provider, subject)`.
    async fn get_oidc_identity(
        &self,
        provider: &str,
        subject: &str,
    ) -> DbResult<Option<OidcIdentity>>;
    /// Lists OIDC identities linked to a user.
    async fn list_oidc_identities(&self, user_id: UserId) -> DbResult<Vec<OidcIdentity>>;
    /// Removes an OIDC identity link.
    async fn delete_oidc_identity(&self, id: Uuid) -> DbResult<bool>;

    /// Creates a scoped Personal Access Token.
    async fn create_pat(&self, pat: &PersonalAccessToken) -> DbResult<()>;
    /// Looks up a Personal Access Token by token hash.
    async fn get_pat_by_token_hash(
        &self,
        token_hash: &str,
    ) -> DbResult<Option<PersonalAccessToken>>;
    /// Lists Personal Access Tokens owned by a user.
    async fn list_pats(&self, user_id: UserId) -> DbResult<Vec<PersonalAccessToken>>;
    /// Updates `last_used_at` for a PAT.
    async fn touch_pat(&self, pat_id: Uuid, used_at: Timestamp) -> DbResult<bool>;
    /// Revokes a PAT.
    async fn revoke_pat(&self, pat_id: Uuid, revoked_at: Timestamp) -> DbResult<bool>;
}

/// Core workspace entities, personal task plans, manual ordering, and full-text task search.
#[async_trait]
pub trait WorkspaceRepo: Send + Sync {
    /// Creates or updates an Area (and synchronizes its `item_tags` atomically).
    async fn upsert_area(&self, owner_id: UserId, area: &Area) -> DbResult<()>;
    /// Fetches an Area by ID with its direct tag IDs.
    async fn get_area(&self, area_id: AreaId) -> DbResult<Option<Area>>;
    /// Lists Areas owned by `owner_id`.
    async fn list_areas_by_owner(&self, owner_id: UserId) -> DbResult<Vec<Area>>;
    /// Deletes an Area by ID.
    async fn delete_area(&self, area_id: AreaId) -> DbResult<bool>;

    /// Creates or updates a Project (and synchronizes its `item_tags` atomically).
    async fn upsert_project(&self, owner_id: UserId, project: &Project) -> DbResult<()>;
    /// Fetches a Project by ID with its direct tag IDs.
    async fn get_project(&self, project_id: ProjectId) -> DbResult<Option<Project>>;
    /// Lists Projects owned by `owner_id`.
    async fn list_projects_by_owner(
        &self,
        owner_id: UserId,
        include_trashed: bool,
    ) -> DbResult<Vec<Project>>;
    /// Deletes a Project by ID.
    async fn delete_project(&self, project_id: ProjectId) -> DbResult<bool>;

    /// Creates or updates a Project Heading.
    async fn upsert_heading(&self, heading: &Heading) -> DbResult<()>;
    /// Fetches a Heading by ID.
    async fn get_heading(&self, heading_id: HeadingId) -> DbResult<Option<Heading>>;
    /// Lists Headings belonging to a Project.
    async fn list_headings_by_project(&self, project_id: ProjectId) -> DbResult<Vec<Heading>>;
    /// Deletes a Heading by ID.
    async fn delete_heading(&self, heading_id: HeadingId) -> DbResult<bool>;
    /// Replaces the cascade-trashed task IDs linked to a Heading atomically.
    ///
    /// Passing an empty slice clears all links for `heading_id`.
    async fn set_heading_trash_links(
        &self,
        heading_id: HeadingId,
        task_ids: &[TaskId],
    ) -> DbResult<()>;
    /// Lists cascade-trashed task IDs linked to a Heading (sorted by `task_id`).
    async fn list_heading_trash_links(&self, heading_id: HeadingId) -> DbResult<Vec<TaskId>>;
    /// Finds the Heading (if any) to which `task_id` is cascade-trash-linked.
    async fn find_heading_trash_link_for_task(
        &self,
        task_id: TaskId,
    ) -> DbResult<Option<HeadingId>>;
    /// Clears all cascade-trash links for a Heading.
    async fn clear_heading_trash_links(&self, heading_id: HeadingId) -> DbResult<()>;

    /// Creates or updates a Task (and synchronizes its `item_tags` + FTS index atomically).
    async fn upsert_task(&self, owner_id: UserId, task: &Task) -> DbResult<()>;
    /// Fetches a Task by ID with its direct tag IDs.
    async fn get_task(&self, task_id: TaskId) -> DbResult<Option<Task>>;
    /// Lists Tasks owned by `owner_id`.
    async fn list_tasks_by_owner(
        &self,
        owner_id: UserId,
        include_trashed: bool,
    ) -> DbResult<Vec<Task>>;
    /// Lists Tasks belonging to a Project (optionally filtered by Heading).
    async fn list_tasks_by_project(
        &self,
        project_id: ProjectId,
        heading_id: Option<HeadingId>,
        include_trashed: bool,
    ) -> DbResult<Vec<Task>>;
    /// Permanently deletes a Task by ID (also removes its FTS index entry).
    async fn delete_task(&self, task_id: TaskId) -> DbResult<bool>;

    /// Creates or updates a ChecklistItem.
    async fn upsert_checklist_item(&self, item: &ChecklistItem) -> DbResult<()>;
    /// Lists ChecklistItems belonging to a Task.
    async fn list_checklist_items(&self, task_id: TaskId) -> DbResult<Vec<ChecklistItem>>;
    /// Deletes a ChecklistItem by ID.
    async fn delete_checklist_item(&self, item_id: ChecklistItemId) -> DbResult<bool>;

    /// Creates or updates a Tag owned by `owner_id`.
    async fn upsert_tag(&self, owner_id: UserId, tag: &Tag) -> DbResult<()>;
    /// Fetches a Tag by ID.
    async fn get_tag(&self, tag_id: TagId) -> DbResult<Option<Tag>>;
    /// Lists Tags owned by `owner_id`.
    async fn list_tags_by_owner(&self, owner_id: UserId) -> DbResult<Vec<Tag>>;
    /// Lists direct references to this exact tag ID, including references from Trash.
    ///
    /// This read does not apply authorization or expand inherited tags. Unknown and
    /// unreferenced tags without a manual order entry return an empty result.
    async fn list_tag_references(&self, tag_id: TagId) -> DbResult<TagReverseReferences>;
    /// Deletes a Tag by ID.
    async fn delete_tag(&self, tag_id: TagId) -> DbResult<bool>;

    /// Replaces the direct tags attached to an Area, Project, or Task atomically.
    async fn set_item_tags(
        &self,
        item_type: TaggedItemType,
        item_id: Uuid,
        tag_ids: &[TagId],
    ) -> DbResult<()>;
    /// Lists direct tag IDs attached to an item.
    async fn list_item_tags(
        &self,
        item_type: TaggedItemType,
        item_id: Uuid,
    ) -> DbResult<Vec<TagId>>;

    /// Creates or updates a Reminder.
    async fn upsert_reminder(&self, reminder: &Reminder) -> DbResult<()>;
    /// Fetches a Reminder by ID.
    async fn get_reminder(&self, reminder_id: ReminderId) -> DbResult<Option<Reminder>>;
    /// Lists Reminders for a Task.
    async fn list_reminders_by_task(&self, task_id: TaskId) -> DbResult<Vec<Reminder>>;
    /// Deletes a Reminder by ID.
    async fn delete_reminder(&self, reminder_id: ReminderId) -> DbResult<bool>;

    /// Creates or updates a RepeatTemplate.
    async fn upsert_repeat_template(
        &self,
        owner_id: UserId,
        template: &RepeatTemplate,
    ) -> DbResult<()>;
    /// Fetches a RepeatTemplate by ID.
    async fn get_repeat_template(
        &self,
        template_id: RepeatTemplateId,
    ) -> DbResult<Option<RepeatTemplate>>;
    /// Lists RepeatTemplates owned by `owner_id`.
    async fn list_repeat_templates_by_owner(
        &self,
        owner_id: UserId,
    ) -> DbResult<Vec<RepeatTemplate>>;
    /// Deletes a RepeatTemplate by ID.
    async fn delete_repeat_template(&self, template_id: RepeatTemplateId) -> DbResult<bool>;

    /// Creates or updates a per-user [`UserTaskPlan`] keyed by `(user_id, task_id)`.
    async fn upsert_user_task_plan(&self, plan: &UserTaskPlan) -> DbResult<()>;
    /// Fetches a user's personal plan for a specific task.
    async fn get_user_task_plan(
        &self,
        user_id: UserId,
        task_id: TaskId,
    ) -> DbResult<Option<UserTaskPlan>>;
    /// Lists a user's personal plans (optionally filtered to plans scheduled on or before `start_date_lte`).
    async fn list_user_task_plans(
        &self,
        user_id: UserId,
        start_date_lte: Option<CalendarDate>,
    ) -> DbResult<Vec<UserTaskPlan>>;
    /// Deletes a user's personal plan for a specific task.
    async fn delete_user_task_plan(&self, user_id: UserId, task_id: TaskId) -> DbResult<bool>;

    /// Creates or updates a manual ordering entry.
    ///
    /// `owner_id` isolates user-private global contexts (`OrderContext::Inbox`, `OrderContext::Tags`).
    async fn upsert_order_entry(&self, owner_id: UserId, entry: &OrderEntry) -> DbResult<()>;
    /// Lists ordering entries for a context sorted by `(position, item_id)`.
    async fn list_order_entries(
        &self,
        owner_id: UserId,
        context: OrderContext,
    ) -> DbResult<Vec<OrderEntry>>;
    /// Deletes a manual ordering entry.
    async fn delete_order_entry(
        &self,
        owner_id: UserId,
        context: OrderContext,
        item_id: Uuid,
    ) -> DbResult<bool>;

    /// Full-text searches tasks visible to `user_id` (owned or via `resource_shares`).
    async fn search_tasks_fts(
        &self,
        user_id: UserId,
        query: &str,
        include_trashed: bool,
        limit: u32,
    ) -> DbResult<Vec<TaskSearchHit>>;
}

/// Container-level sharing (`area` | `project`), share invites, and Personal Today cleanup.
#[async_trait]
pub trait ShareRepo: Send + Sync {
    /// Creates or updates a [`ShareGrant`] keyed by `(resource_type, resource_id, user_id)`.
    async fn upsert_share(&self, grant: &ShareGrant) -> DbResult<()>;
    /// Fetches a specific share grant.
    async fn get_share(&self, scope: ShareScope, user_id: UserId) -> DbResult<Option<ShareGrant>>;
    /// Removes a user's share grant on a container.
    async fn delete_share(&self, scope: ShareScope, user_id: UserId) -> DbResult<bool>;
    /// Lists all members granted access to a shared container.
    async fn list_resource_shares(&self, scope: ShareScope) -> DbResult<Vec<ShareGrant>>;
    /// Lists all containers shared with a user.
    async fn list_user_shares(&self, user_id: UserId) -> DbResult<Vec<ShareGrant>>;

    /// Creates a share invite token record.
    async fn create_share_invite(&self, invite: &ShareInvite) -> DbResult<()>;
    /// Looks up a share invite by hashed token.
    async fn get_share_invite_by_token_hash(
        &self,
        token_hash: &str,
    ) -> DbResult<Option<ShareInvite>>;
    /// Lists share invites for a container.
    async fn list_share_invites(&self, scope: ShareScope) -> DbResult<Vec<ShareInvite>>;
    /// Atomically validates, increments `use_count`, and grants access for a share invite.
    async fn accept_share_invite(
        &self,
        token_hash: &str,
        user_id: UserId,
        now: Timestamp,
    ) -> DbResult<ShareGrant>;
    /// Marks a share invite as revoked.
    async fn revoke_share_invite(&self, invite_id: Uuid, revoked_at: Timestamp) -> DbResult<bool>;

    /// Purges a user's `user_task_plans` rows for tasks belonging to a revoked shared container.
    async fn purge_user_task_plans_for_resource(
        &self,
        user_id: UserId,
        scope: ShareScope,
    ) -> DbResult<u64>;
}

/// Append-only idempotent sync op-log, per-field LWW clocks, and compaction watermarks.
#[async_trait]
pub trait SyncOpRepo: Send + Sync {
    /// Appends a batch of sync ops atomically inside a single transaction.
    ///
    /// Duplicate `op_id` entries are strict no-ops that return `SyncOpStatus::Duplicate` with their
    /// previously assigned `server_seq` without failing the batch.
    async fn append_sync_ops(&self, ops: &[NewSyncOp]) -> DbResult<Vec<AppendSyncOpResult>>;

    /// Loads the owner's sparse declared-parent overrides. A present key with a `None` value is
    /// an explicit root, and overrides for deleted tags outlive their materialized rows.
    /// Load each relevant tag's `deleted` and `parent_id` clocks via [`Self::get_field_clocks`].
    async fn list_tag_parent_sources(
        &self,
        owner_id: UserId,
    ) -> DbResult<BTreeMap<TagId, Option<TagId>>>;

    /// Commits the op-log record, tag projection, causal metadata, and scoped resync watermarks
    /// in one transaction. Duplicate ops leave every part of the patch untouched.
    ///
    /// The caller must serialize authorization, hydration, and commit with competing sync/REST
    /// writers; it must authorize each affected row and supply only intended resync scopes. The
    /// transaction rejects changed delete references and never rewrites another owner's tag.
    async fn commit_tag_sync_op(
        &self,
        owner_id: UserId,
        op: &NewSyncOp,
        patch: &TagSyncPatch,
    ) -> DbResult<AppendSyncOpResult>;

    /// Pulls sync ops strictly after `since_seq` matching any scope in `scopes`, ordered by `server_seq ASC`.
    async fn pull_sync_ops(
        &self,
        since_seq: i64,
        scopes: &[String],
        limit: u32,
    ) -> DbResult<Vec<SyncOpRecord>>;

    /// Reads all per-field LWW clocks for an entity.
    async fn get_field_clocks(
        &self,
        entity_type: &str,
        entity_id: &str,
    ) -> DbResult<Vec<FieldClock>>;

    /// Atomically upserts per-field LWW clocks using deterministic `(hlc_timestamp, actor_id, op_id)` ordering.
    async fn upsert_field_clocks(&self, clocks: &[FieldClock]) -> DbResult<()>;

    /// Returns the highest persisted `server_seq`, or `0` if `sync_ops` is empty.
    async fn latest_server_seq(&self) -> DbResult<i64>;

    /// Reads the tombstone compaction watermark for a scope.
    async fn get_compaction_watermark(
        &self,
        scope_key: &str,
    ) -> DbResult<Option<CompactionWatermark>>;

    /// Monotonically advances the tombstone compaction watermark for a scope.
    async fn set_compaction_watermark(
        &self,
        scope_key: &str,
        compacted_before_seq: i64,
        updated_at: Timestamp,
    ) -> DbResult<()>;
}

/// External references, calendar feeds, webhooks, deliveries, and email-to-inbox mappings.
#[async_trait]
pub trait IntegrationRepo: Send + Sync {
    /// Creates or updates an [`ExternalRef`] link on a task.
    async fn upsert_external_ref(&self, ext_ref: &ExternalRef) -> DbResult<()>;
    /// Lists external references attached to a task.
    async fn list_external_refs_by_task(&self, task_id: TaskId) -> DbResult<Vec<ExternalRef>>;
    /// Looks up external references by `(provider, external_id)`.
    async fn find_external_refs(
        &self,
        provider: &str,
        external_id: &str,
    ) -> DbResult<Vec<ExternalRef>>;
    /// Deletes an external reference by ID.
    async fn delete_external_ref(&self, id: ExternalRefId) -> DbResult<bool>;

    /// Creates or updates a calendar feed configuration.
    async fn upsert_calendar_feed(&self, feed: &CalendarFeed) -> DbResult<()>;
    /// Looks up an outbound calendar feed by secret token hash.
    async fn get_calendar_feed_by_token_hash(
        &self,
        token_hash: &str,
    ) -> DbResult<Option<CalendarFeed>>;
    /// Lists calendar feeds owned by a user.
    async fn list_calendar_feeds(&self, user_id: UserId) -> DbResult<Vec<CalendarFeed>>;
    /// Deletes a calendar feed by ID.
    async fn delete_calendar_feed(&self, id: Uuid) -> DbResult<bool>;

    /// Creates or updates a webhook registration.
    async fn upsert_webhook(&self, webhook: &Webhook) -> DbResult<()>;
    /// Fetches a webhook by ID.
    async fn get_webhook(&self, id: Uuid) -> DbResult<Option<Webhook>>;
    /// Lists webhooks owned by a user.
    async fn list_webhooks(&self, user_id: UserId) -> DbResult<Vec<Webhook>>;
    /// Deletes a webhook by ID.
    async fn delete_webhook(&self, id: Uuid) -> DbResult<bool>;

    /// Creates or updates a webhook delivery record.
    async fn upsert_webhook_delivery(&self, delivery: &WebhookDelivery) -> DbResult<()>;
    /// Lists recent deliveries for a webhook ordered by `created_at DESC`.
    async fn list_webhook_deliveries(
        &self,
        webhook_id: Uuid,
        limit: u32,
    ) -> DbResult<Vec<WebhookDelivery>>;

    /// Creates or updates an email-to-inbox mapping.
    async fn upsert_email_inbox(&self, inbox: &EmailInbox) -> DbResult<()>;
    /// Looks up an email inbox by secret address token hash.
    async fn get_email_inbox_by_token_hash(
        &self,
        address_token_hash: &str,
    ) -> DbResult<Option<EmailInbox>>;
    /// Lists email inboxes owned by a user.
    async fn list_email_inboxes(&self, user_id: UserId) -> DbResult<Vec<EmailInbox>>;
    /// Deletes an email inbox by ID.
    async fn delete_email_inbox(&self, id: Uuid) -> DbResult<bool>;
}

/// Unified storage super-trait implemented by both SQLite and PostgreSQL adapters.
#[async_trait]
pub trait Repository:
    UserRepo + WorkspaceRepo + ShareRepo + SyncOpRepo + IntegrationRepo + Send + Sync + fmt::Debug
{
    /// Verifies database connectivity with a lightweight query.
    async fn health_check(&self) -> DbResult<()>;
}
