//! In-memory reference implementation of [`StoragePort`] for unit tests and downstream testing.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use crate::action::OpLogEntry;
use crate::error::DomainError;
use crate::model::{
    Area, AreaId, ChecklistItem, ChecklistItemId, ExternalRef, ExternalRefId, Heading, HeadingId,
    OpId, OrderContext, OrderEntry, Project, ProjectId, Reminder, ReminderId, RepeatTemplate,
    RepeatTemplateId, ShareGrant, ShareScope, Snapshot, Tag, TagId, Task, TaskId, UserId,
    UserTaskPlan,
};
use crate::ports::{StoragePort, StorageTransaction};

#[derive(Debug, Clone, Default)]
struct MemoryState {
    version: u64,
    tasks: BTreeMap<TaskId, Task>,
    user_task_plans: BTreeMap<(UserId, TaskId), UserTaskPlan>,
    projects: BTreeMap<ProjectId, Project>,
    areas: BTreeMap<AreaId, Area>,
    headings: BTreeMap<HeadingId, Heading>,
    checklist_items: BTreeMap<ChecklistItemId, ChecklistItem>,
    tags: BTreeMap<TagId, Tag>,
    reminders: BTreeMap<ReminderId, Reminder>,
    repeat_templates: BTreeMap<RepeatTemplateId, RepeatTemplate>,
    order_entries: BTreeMap<(OrderContext, Uuid), OrderEntry>,
    external_refs: BTreeMap<ExternalRefId, ExternalRef>,
    share_grants: BTreeMap<(ShareScope, UserId), ShareGrant>,
    oplog: Vec<OpLogEntry>,
    seen_op_ids: HashSet<OpId>,
}

impl MemoryState {
    fn to_snapshot(&self) -> Snapshot {
        Snapshot {
            tasks: self.tasks.values().cloned().collect(),
            user_task_plans: self.user_task_plans.values().cloned().collect(),
            projects: self.projects.values().cloned().collect(),
            areas: self.areas.values().cloned().collect(),
            headings: self.headings.values().cloned().collect(),
            checklist_items: self.checklist_items.values().cloned().collect(),
            tags: self.tags.values().cloned().collect(),
            reminders: self.reminders.values().cloned().collect(),
            repeat_templates: self.repeat_templates.values().cloned().collect(),
            order_entries: self.order_entries.values().cloned().collect(),
            external_refs: self.external_refs.values().cloned().collect(),
            share_grants: self.share_grants.values().cloned().collect(),
        }
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot) {
        self.tasks = snapshot.tasks.into_iter().map(|t| (t.id, t)).collect();
        self.user_task_plans = snapshot
            .user_task_plans
            .into_iter()
            .map(|p| (p.key(), p))
            .collect();
        self.projects = snapshot.projects.into_iter().map(|p| (p.id, p)).collect();
        self.areas = snapshot.areas.into_iter().map(|a| (a.id, a)).collect();
        self.headings = snapshot.headings.into_iter().map(|h| (h.id, h)).collect();
        self.checklist_items = snapshot
            .checklist_items
            .into_iter()
            .map(|c| (c.id, c))
            .collect();
        self.tags = snapshot.tags.into_iter().map(|t| (t.id, t)).collect();
        self.reminders = snapshot.reminders.into_iter().map(|r| (r.id, r)).collect();
        self.repeat_templates = snapshot
            .repeat_templates
            .into_iter()
            .map(|r| (r.id, r))
            .collect();
        self.order_entries = snapshot
            .order_entries
            .into_iter()
            .map(|e| ((e.context, e.item_id), e))
            .collect();
        self.external_refs = snapshot
            .external_refs
            .into_iter()
            .map(|e| (e.id, e))
            .collect();
        self.share_grants = snapshot
            .share_grants
            .into_iter()
            .map(|g| ((g.scope, g.user_id), g))
            .collect();
    }
}

/// In-memory reference [`StoragePort`] with atomic snapshot-isolated transactions.
#[derive(Debug, Clone, Default)]
pub struct MemoryStorage {
    state: Arc<Mutex<MemoryState>>,
}

impl MemoryStorage {
    /// Creates an empty [`MemoryStorage`] instance.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// Staging transaction handle for [`MemoryStorage`].
///
/// Mutations apply only to the transaction's isolated clone until [`StorageTransaction::commit`]
/// is called; dropping or calling [`StorageTransaction::rollback`] discards all writes.
#[derive(Debug)]
pub struct MemoryTransaction<'a> {
    storage: &'a MemoryStorage,
    base_version: u64,
    staged: MemoryState,
}

#[cfg_attr(feature = "wasm", async_trait::async_trait(?Send))]
#[cfg_attr(not(feature = "wasm"), async_trait::async_trait)]
impl StoragePort for MemoryStorage {
    type Tx<'a>
        = MemoryTransaction<'a>
    where
        Self: 'a;

    async fn begin(&self) -> Result<Self::Tx<'_>, DomainError> {
        let guard = self
            .state
            .lock()
            .map_err(|err| DomainError::Storage(format!("lock poisoned: {err}")))?;
        Ok(MemoryTransaction {
            storage: self,
            base_version: guard.version,
            staged: guard.clone(),
        })
    }
}

#[cfg_attr(feature = "wasm", async_trait::async_trait(?Send))]
#[cfg_attr(not(feature = "wasm"), async_trait::async_trait)]
impl StorageTransaction for MemoryTransaction<'_> {
    async fn load_snapshot(&self) -> Result<Snapshot, DomainError> {
        Ok(self.staged.to_snapshot())
    }

    async fn replace_snapshot(&mut self, snapshot: Snapshot) -> Result<(), DomainError> {
        self.staged.apply_snapshot(snapshot);
        Ok(())
    }

    async fn get_task(&self, id: TaskId) -> Result<Option<Task>, DomainError> {
        Ok(self.staged.tasks.get(&id).cloned())
    }

    async fn list_tasks(&self) -> Result<Vec<Task>, DomainError> {
        Ok(self.staged.tasks.values().cloned().collect())
    }

    async fn upsert_task(&mut self, task: Task) -> Result<(), DomainError> {
        self.staged.tasks.insert(task.id, task);
        Ok(())
    }

    async fn delete_task(&mut self, id: TaskId) -> Result<(), DomainError> {
        self.staged.tasks.remove(&id);
        Ok(())
    }

    async fn get_user_task_plan(
        &self,
        user_id: UserId,
        task_id: TaskId,
    ) -> Result<Option<UserTaskPlan>, DomainError> {
        Ok(self
            .staged
            .user_task_plans
            .get(&(user_id, task_id))
            .cloned())
    }

    async fn list_user_task_plans(
        &self,
        user_id: UserId,
    ) -> Result<Vec<UserTaskPlan>, DomainError> {
        Ok(self
            .staged
            .user_task_plans
            .values()
            .filter(|plan| plan.user_id == user_id)
            .cloned()
            .collect())
    }

    async fn upsert_user_task_plan(&mut self, plan: UserTaskPlan) -> Result<(), DomainError> {
        self.staged.user_task_plans.insert(plan.key(), plan);
        Ok(())
    }

    async fn delete_user_task_plan(
        &mut self,
        user_id: UserId,
        task_id: TaskId,
    ) -> Result<(), DomainError> {
        self.staged.user_task_plans.remove(&(user_id, task_id));
        Ok(())
    }

    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, DomainError> {
        Ok(self.staged.projects.get(&id).cloned())
    }

    async fn list_projects(&self) -> Result<Vec<Project>, DomainError> {
        Ok(self.staged.projects.values().cloned().collect())
    }

    async fn upsert_project(&mut self, project: Project) -> Result<(), DomainError> {
        self.staged.projects.insert(project.id, project);
        Ok(())
    }

    async fn delete_project(&mut self, id: ProjectId) -> Result<(), DomainError> {
        self.staged.projects.remove(&id);
        Ok(())
    }

    async fn get_area(&self, id: AreaId) -> Result<Option<Area>, DomainError> {
        Ok(self.staged.areas.get(&id).cloned())
    }

    async fn list_areas(&self) -> Result<Vec<Area>, DomainError> {
        Ok(self.staged.areas.values().cloned().collect())
    }

    async fn upsert_area(&mut self, area: Area) -> Result<(), DomainError> {
        self.staged.areas.insert(area.id, area);
        Ok(())
    }

    async fn delete_area(&mut self, id: AreaId) -> Result<(), DomainError> {
        self.staged.areas.remove(&id);
        Ok(())
    }

    async fn get_heading(&self, id: HeadingId) -> Result<Option<Heading>, DomainError> {
        Ok(self.staged.headings.get(&id).cloned())
    }

    async fn list_headings(&self, project_id: ProjectId) -> Result<Vec<Heading>, DomainError> {
        Ok(self
            .staged
            .headings
            .values()
            .filter(|h| h.project_id == project_id)
            .cloned()
            .collect())
    }

    async fn upsert_heading(&mut self, heading: Heading) -> Result<(), DomainError> {
        self.staged.headings.insert(heading.id, heading);
        Ok(())
    }

    async fn delete_heading(&mut self, id: HeadingId) -> Result<(), DomainError> {
        self.staged.headings.remove(&id);
        Ok(())
    }

    async fn list_checklist_items(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<ChecklistItem>, DomainError> {
        Ok(self
            .staged
            .checklist_items
            .values()
            .filter(|item| item.task_id == task_id)
            .cloned()
            .collect())
    }

    async fn upsert_checklist_item(&mut self, item: ChecklistItem) -> Result<(), DomainError> {
        self.staged.checklist_items.insert(item.id, item);
        Ok(())
    }

    async fn delete_checklist_item(&mut self, id: ChecklistItemId) -> Result<(), DomainError> {
        self.staged.checklist_items.remove(&id);
        Ok(())
    }

    async fn get_tag(&self, id: TagId) -> Result<Option<Tag>, DomainError> {
        Ok(self.staged.tags.get(&id).cloned())
    }

    async fn list_tags(&self) -> Result<Vec<Tag>, DomainError> {
        Ok(self.staged.tags.values().cloned().collect())
    }

    async fn upsert_tag(&mut self, tag: Tag) -> Result<(), DomainError> {
        self.staged.tags.insert(tag.id, tag);
        Ok(())
    }

    async fn delete_tag(&mut self, id: TagId) -> Result<(), DomainError> {
        self.staged.tags.remove(&id);
        Ok(())
    }

    async fn get_reminder(&self, id: ReminderId) -> Result<Option<Reminder>, DomainError> {
        Ok(self.staged.reminders.get(&id).cloned())
    }

    async fn list_reminders(&self, task_id: TaskId) -> Result<Vec<Reminder>, DomainError> {
        Ok(self
            .staged
            .reminders
            .values()
            .filter(|r| r.task_id == task_id)
            .cloned()
            .collect())
    }

    async fn upsert_reminder(&mut self, reminder: Reminder) -> Result<(), DomainError> {
        self.staged.reminders.insert(reminder.id, reminder);
        Ok(())
    }

    async fn delete_reminder(&mut self, id: ReminderId) -> Result<(), DomainError> {
        self.staged.reminders.remove(&id);
        Ok(())
    }

    async fn get_repeat_template(
        &self,
        id: RepeatTemplateId,
    ) -> Result<Option<RepeatTemplate>, DomainError> {
        Ok(self.staged.repeat_templates.get(&id).cloned())
    }

    async fn list_repeat_templates(&self) -> Result<Vec<RepeatTemplate>, DomainError> {
        Ok(self.staged.repeat_templates.values().cloned().collect())
    }

    async fn upsert_repeat_template(
        &mut self,
        template: RepeatTemplate,
    ) -> Result<(), DomainError> {
        self.staged.repeat_templates.insert(template.id, template);
        Ok(())
    }

    async fn delete_repeat_template(&mut self, id: RepeatTemplateId) -> Result<(), DomainError> {
        self.staged.repeat_templates.remove(&id);
        Ok(())
    }

    async fn list_order_entries(
        &self,
        context: OrderContext,
    ) -> Result<Vec<OrderEntry>, DomainError> {
        let mut entries: Vec<OrderEntry> = self
            .staged
            .order_entries
            .values()
            .filter(|entry| entry.context == context)
            .cloned()
            .collect();
        entries.sort_by(|a, b| a.position.cmp(&b.position).then(a.item_id.cmp(&b.item_id)));
        Ok(entries)
    }

    async fn upsert_order_entry(&mut self, entry: OrderEntry) -> Result<(), DomainError> {
        self.staged
            .order_entries
            .insert((entry.context, entry.item_id), entry);
        Ok(())
    }

    async fn delete_order_entry(
        &mut self,
        context: OrderContext,
        item_id: Uuid,
    ) -> Result<(), DomainError> {
        self.staged.order_entries.remove(&(context, item_id));
        Ok(())
    }

    async fn list_external_refs(&self, task_id: TaskId) -> Result<Vec<ExternalRef>, DomainError> {
        Ok(self
            .staged
            .external_refs
            .values()
            .filter(|ext| ext.task_id == task_id)
            .cloned()
            .collect())
    }

    async fn upsert_external_ref(&mut self, external_ref: ExternalRef) -> Result<(), DomainError> {
        self.staged
            .external_refs
            .insert(external_ref.id, external_ref);
        Ok(())
    }

    async fn delete_external_ref(&mut self, id: ExternalRefId) -> Result<(), DomainError> {
        self.staged.external_refs.remove(&id);
        Ok(())
    }

    async fn list_share_grants(&self, scope: ShareScope) -> Result<Vec<ShareGrant>, DomainError> {
        Ok(self
            .staged
            .share_grants
            .values()
            .filter(|g| g.scope == scope)
            .cloned()
            .collect())
    }

    async fn upsert_share_grant(&mut self, grant: ShareGrant) -> Result<(), DomainError> {
        self.staged
            .share_grants
            .insert((grant.scope, grant.user_id), grant);
        Ok(())
    }

    async fn delete_share_grant(
        &mut self,
        scope: ShareScope,
        user_id: UserId,
    ) -> Result<(), DomainError> {
        self.staged.share_grants.remove(&(scope, user_id));
        Ok(())
    }

    async fn append_oplog_entry(&mut self, entry: OpLogEntry) -> Result<(), DomainError> {
        if self.staged.seen_op_ids.insert(entry.meta.op_id) {
            self.staged.oplog.push(entry);
        }
        Ok(())
    }

    async fn list_unsynced_oplog(&self) -> Result<Vec<OpLogEntry>, DomainError> {
        Ok(self
            .staged
            .oplog
            .iter()
            .filter(|entry| !entry.synced)
            .cloned()
            .collect())
    }

    async fn list_all_oplog(&self) -> Result<Vec<OpLogEntry>, DomainError> {
        Ok(self.staged.oplog.clone())
    }

    async fn mark_oplog_synced(&mut self, op_ids: &[OpId]) -> Result<(), DomainError> {
        let targets: HashSet<OpId> = op_ids.iter().copied().collect();
        for entry in &mut self.staged.oplog {
            if targets.contains(&entry.meta.op_id) {
                entry.synced = true;
            }
        }
        Ok(())
    }

    async fn commit(mut self) -> Result<(), DomainError> {
        let mut guard = self
            .storage
            .state
            .lock()
            .map_err(|err| DomainError::Storage(format!("lock poisoned: {err}")))?;
        if guard.version != self.base_version {
            return Err(DomainError::Storage(format!(
                "stale transaction conflict: expected version {}, current version {}",
                self.base_version, guard.version
            )));
        }
        self.staged.version = self.base_version.wrapping_add(1);
        *guard = self.staged;
        Ok(())
    }

    async fn rollback(self) -> Result<(), DomainError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::*;
    use crate::action::{ActionMetadata, DomainAction};
    use crate::calendar::CalendarDate;
    use crate::model::{
        ActorId, ActorType, LifecycleState, OrderKey, PlanningBucket, ProcessingState, Timestamp,
    };

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        let mut future = pin!(future);
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(val) => val,
            Poll::Pending => panic!("MemoryStorage futures must resolve immediately"),
        }
    }

    fn sample_task(user_id: UserId) -> Task {
        let now = Timestamp::from_millis(1_764_201_600_000);
        Task {
            id: TaskId::new(),
            title: "Ship domain core".to_string(),
            notes: "Pure Rust".to_string(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: Some(60),
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            assignee_id: Some(user_id),
            created_by: user_id,
            updated_by: user_id,
            completed_by: None,
            repeat_occurrence: None,
            source_url: None,
            tag_ids: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn memory_storage_transaction_commit_and_rollback() {
        block_on(async {
            let storage = MemoryStorage::new();
            let user_a = UserId::new();
            let user_b = UserId::new();
            let task = sample_task(user_a);
            let today = CalendarDate::new(2026, 11, 27).unwrap();

            // Rolled-back transaction must not leak writes.
            {
                let mut tx = storage.begin().await.unwrap();
                tx.upsert_task(task.clone()).await.unwrap();
                assert_eq!(tx.get_task(task.id).await.unwrap(), Some(task.clone()));
                tx.rollback().await.unwrap();
            }
            assert!(storage.load_snapshot().await.unwrap().tasks.is_empty());

            // Committed transaction persists task, per-user plans, ordering, and op-log.
            let op_id = OpId::new();
            {
                let mut tx = storage.begin().await.unwrap();
                tx.upsert_task(task.clone()).await.unwrap();

                let plan_a = UserTaskPlan {
                    user_id: user_a,
                    task_id: task.id,
                    planning: PlanningBucket::Scheduled(today),
                    evening_intent: true,
                    today_order: Some(OrderKey::new("a0").unwrap()),
                    updated_at: Timestamp::from_millis(1_764_201_600_000),
                };
                let plan_b = UserTaskPlan {
                    user_id: user_b,
                    task_id: task.id,
                    planning: PlanningBucket::Someday,
                    evening_intent: false,
                    today_order: None,
                    updated_at: Timestamp::from_millis(1_764_201_600_000),
                };
                tx.upsert_user_task_plan(plan_a).await.unwrap();
                tx.upsert_user_task_plan(plan_b).await.unwrap();

                tx.upsert_order_entry(OrderEntry {
                    context: OrderContext::PersonalToday(user_a),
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
                // Appending same op_id twice is idempotent.
                tx.append_oplog_entry(entry.clone()).await.unwrap();
                tx.append_oplog_entry(entry).await.unwrap();

                tx.commit().await.unwrap();
            }

            let snapshot = storage.load_snapshot().await.unwrap();
            assert_eq!(snapshot.tasks.len(), 1);
            assert_eq!(snapshot.user_task_plans.len(), 2);

            let mut tx = storage.begin().await.unwrap();
            assert_eq!(tx.list_user_task_plans(user_a).await.unwrap().len(), 1);
            assert_eq!(tx.list_user_task_plans(user_b).await.unwrap().len(), 1);
            assert_eq!(
                tx.list_order_entries(OrderContext::PersonalToday(user_a))
                    .await
                    .unwrap()
                    .len(),
                1
            );
            assert_eq!(tx.list_unsynced_oplog().await.unwrap().len(), 1);
            tx.mark_oplog_synced(&[op_id]).await.unwrap();
            assert!(tx.list_unsynced_oplog().await.unwrap().is_empty());
            assert_eq!(tx.list_all_oplog().await.unwrap().len(), 1);
            tx.commit().await.unwrap();

            // Replace snapshot with empty snapshot clears entities.
            storage.replace_snapshot(Snapshot::default()).await.unwrap();
            assert_eq!(storage.load_snapshot().await.unwrap(), Snapshot::default());
        });
    }

    #[test]
    fn memory_storage_rejects_stale_concurrent_transaction_commit() {
        block_on(async {
            let storage = MemoryStorage::new();
            let user_id = UserId::new();
            let task_a = sample_task(user_id);
            let task_b = sample_task(user_id);

            let mut tx1 = storage.begin().await.unwrap();
            let mut tx2 = storage.begin().await.unwrap();

            tx1.upsert_task(task_a.clone()).await.unwrap();
            tx1.commit().await.unwrap();

            tx2.upsert_task(task_b).await.unwrap();
            let err = tx2.commit().await.unwrap_err();
            assert!(matches!(err, DomainError::Storage(_)));

            // First transaction's write remains intact and un-overwritten.
            let snapshot = storage.load_snapshot().await.unwrap();
            assert_eq!(snapshot.tasks, vec![task_a]);
        });
    }
}
