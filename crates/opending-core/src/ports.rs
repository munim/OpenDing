//! Storage port abstractions (`StoragePort` and `StorageTransaction`).
//!
//! Uses `Send + Sync` bounds on native targets and `?Send` when compiled with
//! `--features wasm` so browser IndexedDB adapters can implement the same traits.

use uuid::Uuid;

use crate::action::OpLogEntry;
use crate::error::DomainError;
use crate::model::{
    Area, AreaId, ChecklistItem, ChecklistItemId, ExternalRef, ExternalRefId, Heading, HeadingId,
    OpId, OrderContext, OrderEntry, Project, ProjectId, Reminder, ReminderId, RepeatTemplate,
    RepeatTemplateId, ShareGrant, ShareScope, Snapshot, Tag, TagId, Task, TaskId, UserId,
    UserTaskPlan,
};

/// Conditional `Send + Sync` supertrait: enforced on native targets, relaxed on `wasm`.
#[cfg(not(feature = "wasm"))]
pub trait MaybeSendSync: Send + Sync {}
#[cfg(not(feature = "wasm"))]
impl<T: Send + Sync + ?Sized> MaybeSendSync for T {}

/// Conditional `Send + Sync` supertrait: relaxed on `wasm` where JS/IndexedDB handles are `!Send`.
#[cfg(feature = "wasm")]
pub trait MaybeSendSync {}
#[cfg(feature = "wasm")]
impl<T: ?Sized> MaybeSendSync for T {}

/// Transactional persistence unit over domain entities, personal overlays, ordering, and op-log.
#[cfg_attr(feature = "wasm", async_trait::async_trait(?Send))]
#[cfg_attr(not(feature = "wasm"), async_trait::async_trait)]
pub trait StorageTransaction: MaybeSendSync {
    /// Loads a full workspace [`Snapshot`] within this transaction.
    async fn load_snapshot(&self) -> Result<Snapshot, DomainError>;

    /// Replaces the entire workspace state with `snapshot` within this transaction.
    async fn replace_snapshot(&mut self, snapshot: Snapshot) -> Result<(), DomainError>;

    // --- Tasks ---

    /// Fetches a task by ID.
    async fn get_task(&self, id: TaskId) -> Result<Option<Task>, DomainError>;

    /// Lists all tasks in the workspace.
    async fn list_tasks(&self) -> Result<Vec<Task>, DomainError>;

    /// Inserts or updates a task record.
    async fn upsert_task(&mut self, task: Task) -> Result<(), DomainError>;

    /// Permanently removes a task record (used by purge).
    async fn delete_task(&mut self, id: TaskId) -> Result<(), DomainError>;

    // --- Personal Today Overlays (`UserTaskPlan`) ---

    /// Fetches a user's personal overlay for a task.
    async fn get_user_task_plan(
        &self,
        user_id: UserId,
        task_id: TaskId,
    ) -> Result<Option<UserTaskPlan>, DomainError>;

    /// Lists all personal overlays belonging to `user_id`.
    async fn list_user_task_plans(&self, user_id: UserId)
    -> Result<Vec<UserTaskPlan>, DomainError>;

    /// Inserts or updates a user's personal overlay for a task.
    async fn upsert_user_task_plan(&mut self, plan: UserTaskPlan) -> Result<(), DomainError>;

    /// Deletes a user's personal overlay for a task.
    async fn delete_user_task_plan(
        &mut self,
        user_id: UserId,
        task_id: TaskId,
    ) -> Result<(), DomainError>;

    // --- Projects ---

    /// Fetches a project by ID.
    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, DomainError>;

    /// Lists all projects in the workspace.
    async fn list_projects(&self) -> Result<Vec<Project>, DomainError>;

    /// Inserts or updates a project record.
    async fn upsert_project(&mut self, project: Project) -> Result<(), DomainError>;

    /// Permanently removes a project record.
    async fn delete_project(&mut self, id: ProjectId) -> Result<(), DomainError>;

    // --- Areas ---

    /// Fetches an area by ID.
    async fn get_area(&self, id: AreaId) -> Result<Option<Area>, DomainError>;

    /// Lists all areas in the workspace.
    async fn list_areas(&self) -> Result<Vec<Area>, DomainError>;

    /// Inserts or updates an area record.
    async fn upsert_area(&mut self, area: Area) -> Result<(), DomainError>;

    /// Permanently removes an area record.
    async fn delete_area(&mut self, id: AreaId) -> Result<(), DomainError>;

    // --- Headings ---

    /// Fetches a heading by ID.
    async fn get_heading(&self, id: HeadingId) -> Result<Option<Heading>, DomainError>;

    /// Lists all headings belonging to `project_id`.
    async fn list_headings(&self, project_id: ProjectId) -> Result<Vec<Heading>, DomainError>;

    /// Inserts or updates a heading record.
    async fn upsert_heading(&mut self, heading: Heading) -> Result<(), DomainError>;

    /// Permanently removes a heading record.
    async fn delete_heading(&mut self, id: HeadingId) -> Result<(), DomainError>;

    // --- Checklist Items ---

    /// Lists all checklist items owned by `task_id`.
    async fn list_checklist_items(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<ChecklistItem>, DomainError>;

    /// Inserts or updates a checklist item.
    async fn upsert_checklist_item(&mut self, item: ChecklistItem) -> Result<(), DomainError>;

    /// Permanently removes a checklist item.
    async fn delete_checklist_item(&mut self, id: ChecklistItemId) -> Result<(), DomainError>;

    // --- Tags ---

    /// Fetches a tag by ID.
    async fn get_tag(&self, id: TagId) -> Result<Option<Tag>, DomainError>;

    /// Lists all tags in the workspace.
    async fn list_tags(&self) -> Result<Vec<Tag>, DomainError>;

    /// Inserts or updates a tag record.
    async fn upsert_tag(&mut self, tag: Tag) -> Result<(), DomainError>;

    /// Permanently removes a tag record.
    async fn delete_tag(&mut self, id: TagId) -> Result<(), DomainError>;

    // --- Reminders ---

    /// Fetches a reminder by ID.
    async fn get_reminder(&self, id: ReminderId) -> Result<Option<Reminder>, DomainError>;

    /// Lists all reminders attached to `task_id`.
    async fn list_reminders(&self, task_id: TaskId) -> Result<Vec<Reminder>, DomainError>;

    /// Inserts or updates a reminder record.
    async fn upsert_reminder(&mut self, reminder: Reminder) -> Result<(), DomainError>;

    /// Permanently removes a reminder record.
    async fn delete_reminder(&mut self, id: ReminderId) -> Result<(), DomainError>;

    // --- Repeat Templates ---

    /// Fetches a repeat template by ID.
    async fn get_repeat_template(
        &self,
        id: RepeatTemplateId,
    ) -> Result<Option<RepeatTemplate>, DomainError>;

    /// Lists all repeat templates in the workspace.
    async fn list_repeat_templates(&self) -> Result<Vec<RepeatTemplate>, DomainError>;

    /// Inserts or updates a repeat template record.
    async fn upsert_repeat_template(&mut self, template: RepeatTemplate)
    -> Result<(), DomainError>;

    /// Permanently removes a repeat template record.
    async fn delete_repeat_template(&mut self, id: RepeatTemplateId) -> Result<(), DomainError>;

    // --- Manual Ordering ---

    /// Lists all order entries in the given [`OrderContext`].
    async fn list_order_entries(
        &self,
        context: OrderContext,
    ) -> Result<Vec<OrderEntry>, DomainError>;

    /// Inserts or updates a manual order entry.
    async fn upsert_order_entry(&mut self, entry: OrderEntry) -> Result<(), DomainError>;

    /// Removes a manual order entry.
    async fn delete_order_entry(
        &mut self,
        context: OrderContext,
        item_id: Uuid,
    ) -> Result<(), DomainError>;

    // --- External Refs ---

    /// Lists all external references attached to `task_id`.
    async fn list_external_refs(&self, task_id: TaskId) -> Result<Vec<ExternalRef>, DomainError>;

    /// Inserts or updates an external reference.
    async fn upsert_external_ref(&mut self, external_ref: ExternalRef) -> Result<(), DomainError>;

    /// Permanently removes an external reference.
    async fn delete_external_ref(&mut self, id: ExternalRefId) -> Result<(), DomainError>;

    // --- Share Grants ---

    /// Lists all share grants for `scope`.
    async fn list_share_grants(&self, scope: ShareScope) -> Result<Vec<ShareGrant>, DomainError>;

    /// Inserts or updates a share grant.
    async fn upsert_share_grant(&mut self, grant: ShareGrant) -> Result<(), DomainError>;

    /// Revokes a share grant for `(scope, user_id)`.
    async fn delete_share_grant(
        &mut self,
        scope: ShareScope,
        user_id: UserId,
    ) -> Result<(), DomainError>;

    // --- Local Op-Log Queue ---

    /// Appends an entry to the local operation log (idempotent on `op_id`).
    async fn append_oplog_entry(&mut self, entry: OpLogEntry) -> Result<(), DomainError>;

    /// Lists all local op-log entries not yet marked synced.
    async fn list_unsynced_oplog(&self) -> Result<Vec<OpLogEntry>, DomainError>;

    /// Lists all local op-log entries in insertion order.
    async fn list_all_oplog(&self) -> Result<Vec<OpLogEntry>, DomainError>;

    /// Marks the specified operation IDs as synced.
    async fn mark_oplog_synced(&mut self, op_ids: &[OpId]) -> Result<(), DomainError>;

    // --- Transaction Lifecycle ---

    /// Atomically commits all staged mutations in this transaction.
    async fn commit(self) -> Result<(), DomainError>;

    /// Discards all staged mutations in this transaction.
    async fn rollback(self) -> Result<(), DomainError>;
}

/// Asynchronous storage backend port implemented by SQLite, Postgres, IndexedDB, and in-memory adapters.
#[cfg_attr(feature = "wasm", async_trait::async_trait(?Send))]
#[cfg_attr(not(feature = "wasm"), async_trait::async_trait)]
pub trait StoragePort: MaybeSendSync {
    /// Transaction handle type returned by [`Self::begin`].
    type Tx<'a>: StorageTransaction + 'a
    where
        Self: 'a;

    /// Begins a new isolated storage transaction.
    async fn begin(&self) -> Result<Self::Tx<'_>, DomainError>;

    /// Convenience helper loading a complete workspace [`Snapshot`].
    async fn load_snapshot(&self) -> Result<Snapshot, DomainError> {
        let tx = self.begin().await?;
        tx.load_snapshot().await
    }

    /// Convenience helper atomically replacing the entire workspace [`Snapshot`].
    async fn replace_snapshot(&self, snapshot: Snapshot) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        tx.replace_snapshot(snapshot).await?;
        tx.commit().await
    }
}
