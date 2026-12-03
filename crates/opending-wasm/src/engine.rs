//! Pure-Rust stateful engine core for `opending-wasm`.
//!
//! Separated from `wasm_bindgen` wrappers so all domain transitions, view queries,
//! delta generation, and snapshot roundtrips run under native `cargo test`.

use std::collections::{BTreeMap, HashSet};

use opending_core::reducer::{
    ActionContext, StateMutation, WorkspaceState, apply_action_with_context, apply_undo,
};
use opending_core::sync::{FieldStamp, SyncState};
use opending_core::wire::TagSyncMetadata;
use opending_core::{
    ActionMetadata, ActorCapabilities, ActorId, ActorType, Area, CalendarDate, ChecklistItem,
    DomainAction, DomainError, ExternalRef, Heading, HeadingId, OpId, OpLogEntry, OrderContext,
    OrderEntry, PlanningBucket, ProcessingState, Project, Reminder, RepeatTemplate, ShareGrant,
    Snapshot, Tag, Task, TaskId, Timestamp, UserId, UserTaskPlan,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Flexible input payload accepted by `apply_action`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ActionInput {
    /// Envelope carrying explicit metadata, capabilities, and reference date.
    Envelope(ActionEnvelope),
    /// Bare `DomainAction` (engine fills default metadata).
    Bare(DomainAction),
}

/// Optional metadata fields supplied by JS callers; omitted fields are defaulted.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialActionMetadata {
    /// Optional idempotent operation ID.
    pub op_id: Option<OpId>,
    /// Optional actor ID.
    pub actor_id: Option<ActorId>,
    /// Optional actor classification.
    pub actor_type: Option<ActorType>,
    /// Optional UTC epoch millisecond timestamp.
    pub timestamp_ms: Option<Timestamp>,
}

/// Full action dispatch envelope passed from JS/WASM callers.
#[derive(Debug, Clone, Deserialize)]
pub struct ActionEnvelope {
    /// Domain command to validate and apply.
    pub action: DomainAction,
    /// Optional action metadata.
    #[serde(default)]
    pub meta: PartialActionMetadata,
    /// Optional capability flags.
    #[serde(default)]
    pub capabilities: ActorCapabilities,
    /// Optional reference local calendar date (`YYYY-MM-DD`) for `evening_intent` checks.
    #[serde(default)]
    pub today: Option<CalendarDate>,
}

/// Record format matching the IndexedDB `entities` store (`keyPath: ["kind", "id"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityRecord {
    /// Entity kind discriminator (`"task"`, `"project"`, `"area"`, `"tag"`, ...).
    pub kind: String,
    /// Stringified entity ID.
    pub id: String,
    /// Serialized entity JSON payload.
    pub data: Value,
}

/// Composite key matching IndexedDB `entities` deletions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityKey {
    /// Entity kind discriminator.
    pub kind: String,
    /// Stringified entity ID.
    pub id: String,
}

/// Composite key matching IndexedDB `user_plans` deletions (`["user_id", "task_id"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPlanKey {
    /// User identifier.
    pub user_id: UserId,
    /// Task identifier.
    pub task_id: TaskId,
}

/// Record format matching the IndexedDB `orders` store (`keyPath: "context_key"`).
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

/// Exact entity, plan, and ordering deltas produced by a single mutation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityDeltas {
    /// Entities inserted or updated in IndexedDB `entities`.
    pub upserted_entities: Vec<EntityRecord>,
    /// Entities deleted from IndexedDB `entities`.
    pub deleted_entities: Vec<EntityKey>,
    /// Personal plans inserted or updated in IndexedDB `user_plans`.
    pub upserted_user_plans: Vec<UserTaskPlan>,
    /// Personal plans deleted from IndexedDB `user_plans`.
    pub deleted_user_plans: Vec<UserPlanKey>,
    /// Ordering context records inserted or updated in IndexedDB `orders`.
    pub upserted_orders: Vec<OrderContextRecord>,
    /// Ordering context keys deleted from IndexedDB `orders`.
    pub deleted_order_keys: Vec<String>,
    /// Cascading heading-trash recovery links inserted or updated in IndexedDB.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upserted_heading_trash_links: Vec<HeadingTrashLinkRecord>,
    /// Heading identifiers whose cascading trash recovery links were cleared.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_heading_trash_link_ids: Vec<HeadingId>,
    /// Updated tag merge state; stored with the entity deltas and op log in one transaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_state_v1: Option<TagSyncMetadata>,
}

/// Structured result returned after a successful `apply_action`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchResult {
    /// Appended local op-log entry (ready for `op_outbox`).
    pub op: OpLogEntry,
    /// Stringified identifiers of entities touched by this mutation.
    pub affected_ids: Vec<String>,
    /// Serialized post-mutation workspace [`Snapshot`].
    pub snapshot_json: String,
    /// Targeted IndexedDB deltas to commit in a single `readwrite` transaction.
    pub entity_deltas: EntityDeltas,
}

/// Smart-list and workspace views supported by `query_view`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewKind {
    /// Unprocessed Inbox capture list.
    Inbox,
    /// Tasks scheduled for today or overdue.
    Today,
    /// Tasks scheduled strictly after today.
    Upcoming,
    /// Processed active tasks not deferred to Someday or future dates.
    Anytime,
    /// Tasks deferred to Someday.
    Someday,
    /// Completed/canceled tasks archived into Logbook.
    Logbook,
    /// Soft-deleted recoverable Trash items.
    Trash,
    /// All non-trashed items (or full active workspace).
    All,
}

/// Query payload for `query_view`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewQuery {
    /// Target view to project.
    pub view: ViewKind,
    /// Optional local calendar date (`YYYY-MM-DD`) used for Today/Upcoming comparisons.
    #[serde(default)]
    pub today: Option<CalendarDate>,
    /// Optional user ID for Personal Today Overlay lookup.
    #[serde(default)]
    pub user_id: Option<UserId>,
}

/// Summary badge counts across all smart views.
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

/// Projected view returned by `query_view`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewSnapshot {
    /// Queried view kind.
    pub view: ViewKind,
    /// Matching tasks for this view.
    pub tasks: Vec<Task>,
    /// Relevant personal overlays for the returned tasks.
    pub user_task_plans: Vec<UserTaskPlan>,
    /// Matching projects.
    pub projects: Vec<Project>,
    /// Workspace areas.
    pub areas: Vec<Area>,
    /// View badge counts across smart lists.
    pub counts: ViewCounts,
}

/// Summary counts returned by `import_snapshot_json`.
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SyncReplay {
    pending: Vec<OpLogEntry>,
    today: CalendarDate,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tag_state_v1: Option<TagSyncMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sync_replay_v1: Option<SyncReplay>,
}

impl EngineSnapshotPayload {
    fn from_snapshot_and_links(
        snapshot: Snapshot,
        heading_trash_links: BTreeMap<HeadingId, Vec<TaskId>>,
        tag_state_v1: Option<TagSyncMetadata>,
    ) -> Self {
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
            heading_trash_links: heading_trash_links
                .into_iter()
                .filter(|(_, ids)| !ids.is_empty())
                .collect(),
            tag_state_v1,
            sync_replay_v1: None,
        }
    }

    fn into_workspace(self) -> (WorkspaceState, Option<TagSyncMetadata>) {
        let mut workspace = WorkspaceState::from_snapshot(Snapshot {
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
        });
        workspace.heading_trash_links = self
            .heading_trash_links
            .into_iter()
            .filter(|(_, ids)| !ids.is_empty())
            .collect();
        if let Some(metadata) = self.tag_state_v1 {
            let owner = metadata.owner_id;
            let state = SyncState::from_tag_snapshot(workspace, Some(metadata));
            let metadata = state.tag_sync_metadata(owner);
            (state.workspace, Some(metadata))
        } else {
            (workspace, None)
        }
    }
}

/// Pure-Rust in-memory state machine wrapped by [`crate::WasmEngine`].
#[derive(Debug, Clone)]
pub struct EngineCore {
    workspace: WorkspaceState,
    snapshot: Snapshot,
    tag_state: Option<TagSyncMetadata>,
    default_actor_id: ActorId,
}

impl EngineCore {
    /// Creates a new engine hydrated from an optional JSON [`Snapshot`].
    pub fn from_snapshot_json(snapshot_json: Option<&str>) -> Result<Self, DomainError> {
        let parsed = match snapshot_json {
            Some(raw) if !raw.trim().is_empty() => {
                serde_json::from_str::<EngineSnapshotPayload>(raw)?
            }
            _ => EngineSnapshotPayload::default(),
        };
        let (workspace, tag_state) = parsed.into_workspace();
        let snapshot = workspace.to_snapshot();
        Ok(Self {
            workspace,
            snapshot,
            tag_state,
            default_actor_id: ActorId::new(),
        })
    }

    /// Returns an immutable reference to the current workspace [`Snapshot`].
    #[must_use]
    pub const fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// Returns cascading heading-trash recovery links in the current workspace.
    #[must_use]
    pub const fn heading_trash_links(&self) -> &BTreeMap<HeadingId, Vec<TaskId>> {
        &self.workspace.heading_trash_links
    }

    /// Exports the workspace with its internal, versioned storage metadata as JSON.
    pub fn export_snapshot_json(&self) -> Result<String, DomainError> {
        let payload = EngineSnapshotPayload::from_snapshot_and_links(
            self.snapshot.clone(),
            self.workspace.heading_trash_links.clone(),
            self.tag_state.clone(),
        );
        Ok(serde_json::to_string(&payload)?)
    }

    /// Replaces the current workspace [`Snapshot`] from a JSON payload.
    pub fn import_snapshot_json(&mut self, payload: &str) -> Result<ImportSummary, DomainError> {
        let mut parsed: EngineSnapshotPayload = serde_json::from_str(payload)?;
        let replay = parsed.sync_replay_v1.take();
        let (workspace, tag_state) = parsed.into_workspace();
        let mut next = Self {
            snapshot: workspace.to_snapshot(),
            workspace,
            tag_state,
            default_actor_id: self.default_actor_id,
        };
        if let Some(replay) = replay {
            for entry in replay.pending {
                let is_delete = matches!(entry.action, DomainAction::DeleteTag { .. });
                let result = next.apply_action(
                    entry.action,
                    entry.meta,
                    ActorCapabilities {
                        allow_permanent_purge: true,
                    },
                    Some(replay.today),
                );
                // Non-applicable ordinary ops still receive a server ACK/rejection.
                if is_delete {
                    result?;
                }
            }
        }
        let summary = ImportSummary::from_snapshot(&next.snapshot);
        *self = next;
        Ok(summary)
    }

    /// Parses, validates, and applies a domain command (either bare or enveloped).
    pub fn apply_action_json(&mut self, action_json: &str) -> Result<DispatchResult, DomainError> {
        let input: ActionInput = serde_json::from_str(action_json)?;
        let (action, partial_meta, capabilities, today) = match input {
            ActionInput::Envelope(env) => (env.action, env.meta, env.capabilities, env.today),
            ActionInput::Bare(action) => (
                action,
                PartialActionMetadata::default(),
                ActorCapabilities::default(),
                None,
            ),
        };

        let meta = ActionMetadata {
            op_id: partial_meta.op_id.unwrap_or_else(OpId::new),
            actor_id: partial_meta.actor_id.unwrap_or(self.default_actor_id),
            actor_type: partial_meta.actor_type.unwrap_or(ActorType::Human),
            timestamp_ms: partial_meta
                .timestamp_ms
                .unwrap_or_else(|| Timestamp::from_millis(0)),
        };

        self.apply_action(action, meta, capabilities, today)
    }

    /// Validates and applies a [`DomainAction`] via `opending-core`'s pure reducer,
    /// mutating `self.workspace` and `self.snapshot` atomically on success.
    pub fn apply_action(
        &mut self,
        action: DomainAction,
        meta: ActionMetadata,
        capabilities: ActorCapabilities,
        today: Option<CalendarDate>,
    ) -> Result<DispatchResult, DomainError> {
        let ctx = ActionContext {
            capabilities,
            today,
        };
        if matches!(
            action,
            DomainAction::UpsertTag { .. } | DomainAction::DeleteTag { .. }
        ) {
            return self.apply_tag_action(action, meta, ctx);
        }
        let mut projected = action.clone();
        if let Some(state) = &self.tag_state {
            match &mut projected {
                DomainAction::CreateTask { tag_ids, .. }
                | DomainAction::CreateProject { tag_ids, .. }
                | DomainAction::CreateArea { tag_ids, .. }
                | DomainAction::SetItemTags { tag_ids, .. } => {
                    tag_ids.retain(|id| !state.deletion_clocks.contains_key(id));
                }
                DomainAction::ReorderItem {
                    context: OrderContext::Tags,
                    item_id,
                    ..
                } if state
                    .deletion_clocks
                    .contains_key(&opending_core::TagId::from_uuid(*item_id)) =>
                {
                    return Err(DomainError::InvalidTransition(
                        "tag has been deleted".into(),
                    ));
                }
                _ => {}
            }
        }
        let effect = apply_action_with_context(&mut self.workspace, projected, meta, ctx)?;

        let result = (|| -> Result<DispatchResult, DomainError> {
            let (deltas, affected_ids) =
                collect_entity_deltas(&self.workspace, &effect.op_patch.mutations)?;
            let next_snapshot = self.workspace.to_snapshot();
            let snapshot_json =
                serde_json::to_string(&EngineSnapshotPayload::from_snapshot_and_links(
                    next_snapshot.clone(),
                    self.workspace.heading_trash_links.clone(),
                    None,
                ))?;
            self.snapshot = next_snapshot;

            Ok(DispatchResult {
                op: OpLogEntry {
                    meta,
                    action,
                    synced: false,
                },
                affected_ids,
                snapshot_json,
                entity_deltas: deltas,
            })
        })();

        if result.is_err() {
            let _ = apply_undo(&mut self.workspace, &effect.undo_patch);
        }

        result
    }

    fn apply_tag_action(
        &mut self,
        action: DomainAction,
        meta: ActionMetadata,
        ctx: ActionContext,
    ) -> Result<DispatchResult, DomainError> {
        let previous = &self.tag_state;
        let mut next = SyncState::from_tag_snapshot(self.workspace.clone(), previous.clone());
        action.validate(&meta, ctx.capabilities)?;
        if let DomainAction::UpsertTag {
            tag_id, parent_id, ..
        } = &action
            && !next.is_purged(opending_core::sync::EntityKind::Tag, tag_id.as_uuid())
            && !parent_id.is_some_and(|id| {
                next.is_purged(opending_core::sync::EntityKind::Tag, id.as_uuid())
            })
        {
            // Preserve the reducer's hierarchy validation for ordinary tag edits. A
            // late reference to a tombstone must instead use sync's ancestry projection.
            let effect = apply_action_with_context(&mut next.workspace, action.clone(), meta, ctx)?;
            apply_undo(&mut next.workspace, &effect.undo_patch)?;
        }
        next.merge_tag_mutation(
            &action,
            FieldStamp::new(meta.timestamp_ms, 0, meta.actor_id, meta.op_id),
        );
        let owner = previous.as_ref().map_or_else(
            || UserId::from_uuid(meta.actor_id.as_uuid()),
            |state| state.owner_id,
        );
        let next_metadata = next.tag_sync_metadata(owner);
        let mutations = tag_action_mutations(&self.workspace, &next.workspace, &action);
        let (mut deltas, affected_ids) = collect_entity_deltas(&next.workspace, &mutations)?;
        if previous.as_ref() != Some(&next_metadata) {
            deltas.tag_state_v1 = Some(next_metadata.clone());
        }
        let snapshot = next.workspace.to_snapshot();
        let snapshot_json =
            serde_json::to_string(&EngineSnapshotPayload::from_snapshot_and_links(
                snapshot.clone(),
                next.workspace.heading_trash_links.clone(),
                None,
            ))?;
        self.workspace = next.workspace;
        self.snapshot = snapshot;
        self.tag_state = Some(next_metadata);
        Ok(DispatchResult {
            op: OpLogEntry {
                meta,
                action,
                synced: false,
            },
            affected_ids,
            snapshot_json,
            entity_deltas: deltas,
        })
    }

    /// Evaluates a smart-list [`ViewQuery`] against the current [`Snapshot`].
    pub fn query_view_json(&self, query_json: &str) -> Result<ViewSnapshot, DomainError> {
        let query: ViewQuery = serde_json::from_str(query_json)?;
        Ok(self.query_view(&query))
    }

    /// Projects tasks, plans, projects, areas, and badge counts for `query`.
    #[must_use]
    pub fn query_view(&self, query: &ViewQuery) -> ViewSnapshot {
        let counts = self.compute_counts(query.today, query.user_id);

        let tasks: Vec<Task> = self
            .snapshot
            .tasks
            .iter()
            .filter(|task| self.task_matches_view(task, query.view, query.today, query.user_id))
            .cloned()
            .collect();

        let task_ids: HashSet<TaskId> = tasks.iter().map(|t| t.id).collect();
        let user_task_plans: Vec<UserTaskPlan> = self
            .snapshot
            .user_task_plans
            .iter()
            .filter(|plan| {
                task_ids.contains(&plan.task_id)
                    && query.user_id.is_none_or(|uid| plan.user_id == uid)
            })
            .cloned()
            .collect();

        let projects: Vec<Project> = self
            .snapshot
            .projects
            .iter()
            .filter(|project| match query.view {
                ViewKind::Trash => project.trashed_at.is_some(),
                ViewKind::Logbook => project.trashed_at.is_none() && project.logged_at.is_some(),
                _ => project.trashed_at.is_none() && project.logged_at.is_none(),
            })
            .cloned()
            .collect();

        ViewSnapshot {
            view: query.view,
            tasks,
            user_task_plans,
            projects,
            areas: self.snapshot.areas.clone(),
            counts,
        }
    }

    fn plan_for_task(&self, task_id: TaskId, user_id: Option<UserId>) -> Option<&UserTaskPlan> {
        match user_id {
            Some(uid) => self
                .snapshot
                .user_task_plans
                .iter()
                .find(|p| p.task_id == task_id && p.user_id == uid),
            None => self
                .snapshot
                .user_task_plans
                .iter()
                .find(|p| p.task_id == task_id),
        }
    }

    fn task_matches_view(
        &self,
        task: &Task,
        view: ViewKind,
        today: Option<CalendarDate>,
        user_id: Option<UserId>,
    ) -> bool {
        let plan = self.plan_for_task(task.id, user_id);
        match view {
            ViewKind::Trash => task.is_trashed(),
            ViewKind::Logbook => !task.is_trashed() && task.is_logged(),
            ViewKind::Inbox => {
                !task.is_trashed() && !task.is_logged() && task.processing == ProcessingState::Inbox
            }
            ViewKind::Today => {
                if task.is_trashed() || task.is_logged() {
                    return false;
                }
                match plan.map(|p| p.planning) {
                    Some(PlanningBucket::Scheduled(date)) => today.is_none_or(|t| date <= t),
                    _ => false,
                }
            }
            ViewKind::Upcoming => {
                if task.is_trashed() || task.is_logged() {
                    return false;
                }
                match (plan.map(|p| p.planning), today) {
                    (Some(PlanningBucket::Scheduled(date)), Some(t)) => date > t,
                    _ => false,
                }
            }
            ViewKind::Someday => {
                !task.is_trashed()
                    && !task.is_logged()
                    && matches!(plan.map(|p| p.planning), Some(PlanningBucket::Someday))
            }
            ViewKind::Anytime => {
                if task.is_trashed()
                    || task.is_logged()
                    || task.processing != ProcessingState::Processed
                {
                    return false;
                }
                match plan.map(|p| p.planning) {
                    None | Some(PlanningBucket::Active) => true,
                    Some(PlanningBucket::Scheduled(date)) => today.is_some_and(|t| date <= t),
                    Some(PlanningBucket::Someday) => false,
                }
            }
            ViewKind::All => !task.is_trashed(),
        }
    }

    fn compute_counts(&self, today: Option<CalendarDate>, user_id: Option<UserId>) -> ViewCounts {
        let mut counts = ViewCounts::default();
        for task in &self.snapshot.tasks {
            if self.task_matches_view(task, ViewKind::Inbox, today, user_id) {
                counts.inbox += 1;
            }
            if self.task_matches_view(task, ViewKind::Today, today, user_id) {
                counts.today += 1;
            }
            if self.task_matches_view(task, ViewKind::Upcoming, today, user_id) {
                counts.upcoming += 1;
            }
            if self.task_matches_view(task, ViewKind::Anytime, today, user_id) {
                counts.anytime += 1;
            }
            if self.task_matches_view(task, ViewKind::Someday, today, user_id) {
                counts.someday += 1;
            }
            if self.task_matches_view(task, ViewKind::Logbook, today, user_id) {
                counts.logbook += 1;
            }
            if self.task_matches_view(task, ViewKind::Trash, today, user_id) {
                counts.trash += 1;
            }
        }
        counts
    }
}

/// Computes a deterministic string key for [`OrderContext`] matching IndexedDB's `orders` store.
#[must_use]
pub fn order_context_key(context: OrderContext) -> String {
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

fn tag_action_mutations(
    previous: &WorkspaceState,
    next: &WorkspaceState,
    action: &DomainAction,
) -> Vec<StateMutation> {
    let mut mutations = Vec::new();
    for (id, tag) in &next.tags {
        if previous.tags.get(id) != Some(tag) {
            mutations.push(StateMutation::UpsertTag(tag.clone()));
        }
    }
    if let DomainAction::DeleteTag { tag_id } = action {
        if previous.tags.contains_key(tag_id) && !next.tags.contains_key(tag_id) {
            mutations.push(StateMutation::DeleteTag(*tag_id));
        }
        for (id, entity) in &next.tasks {
            if previous.tasks.get(id) != Some(entity) {
                mutations.push(StateMutation::UpsertTask(entity.clone()));
            }
        }
        for (id, entity) in &next.projects {
            if previous.projects.get(id) != Some(entity) {
                mutations.push(StateMutation::UpsertProject(entity.clone()));
            }
        }
        for (id, entity) in &next.areas {
            if previous.areas.get(id) != Some(entity) {
                mutations.push(StateMutation::UpsertArea(entity.clone()));
            }
        }
        let key = (OrderContext::Tags, tag_id.as_uuid());
        if previous.order_entries.contains_key(&key) && !next.order_entries.contains_key(&key) {
            mutations.push(StateMutation::DeleteOrderEntry {
                context: key.0,
                item_id: key.1,
            });
        }
    }
    mutations
}

fn collect_entity_deltas(
    workspace: &WorkspaceState,
    mutations: &[StateMutation],
) -> Result<(EntityDeltas, Vec<String>), DomainError> {
    let mut deltas = EntityDeltas::default();
    let mut affected_ids: Vec<String> = Vec::new();
    let mut seen_affected: HashSet<String> = HashSet::new();
    let mut seen_upserted: HashSet<(&'static str, String)> = HashSet::new();
    let mut seen_deleted: HashSet<(&'static str, String)> = HashSet::new();
    let mut seen_upserted_plans: HashSet<(UserId, TaskId)> = HashSet::new();
    let mut seen_deleted_plans: HashSet<(UserId, TaskId)> = HashSet::new();
    let mut seen_upserted_heading_links: HashSet<HeadingId> = HashSet::new();
    let mut seen_deleted_heading_links: HashSet<HeadingId> = HashSet::new();
    let mut touched_order_contexts: Vec<OrderContext> = Vec::new();

    let mut push_affected = |id: String| {
        if seen_affected.insert(id.clone()) {
            affected_ids.push(id);
        }
    };

    for mutation in mutations {
        match mutation {
            StateMutation::UpsertTask(reducer_task) => {
                let id_str = reducer_task.id.to_string();
                push_affected(id_str.clone());
                if let Some(task) = workspace.tasks.get(&reducer_task.id)
                    && seen_upserted.insert(("task", id_str.clone()))
                {
                    deltas
                        .upserted_entities
                        .push(entity_record("task", &id_str, task)?);
                }
            }
            StateMutation::DeleteTask(id) => {
                let id_str = id.to_string();
                push_affected(id_str.clone());
                if !workspace.tasks.contains_key(id)
                    && seen_deleted.insert(("task", id_str.clone()))
                {
                    deltas.deleted_entities.push(EntityKey {
                        kind: "task".to_string(),
                        id: id_str,
                    });
                }
            }
            StateMutation::UpsertUserTaskPlan(reducer_plan) => {
                let key = reducer_plan.key();
                push_affected(reducer_plan.task_id.to_string());
                if let Some(plan) = workspace.user_task_plans.get(&key)
                    && seen_upserted_plans.insert(key)
                {
                    deltas.upserted_user_plans.push(plan.clone());
                }
            }
            StateMutation::DeleteUserTaskPlan { user_id, task_id } => {
                let key = (*user_id, *task_id);
                push_affected(task_id.to_string());
                if !workspace.user_task_plans.contains_key(&key) && seen_deleted_plans.insert(key) {
                    deltas.deleted_user_plans.push(UserPlanKey {
                        user_id: *user_id,
                        task_id: *task_id,
                    });
                }
            }
            StateMutation::UpsertProject(reducer_project) => {
                let id_str = reducer_project.id.to_string();
                push_affected(id_str.clone());
                if let Some(project) = workspace.projects.get(&reducer_project.id)
                    && seen_upserted.insert(("project", id_str.clone()))
                {
                    deltas
                        .upserted_entities
                        .push(entity_record("project", &id_str, project)?);
                }
            }
            StateMutation::DeleteProject(id) => {
                let id_str = id.to_string();
                push_affected(id_str.clone());
                if !workspace.projects.contains_key(id)
                    && seen_deleted.insert(("project", id_str.clone()))
                {
                    deltas.deleted_entities.push(EntityKey {
                        kind: "project".to_string(),
                        id: id_str,
                    });
                }
            }
            StateMutation::UpsertArea(reducer_area) => {
                let id_str = reducer_area.id.to_string();
                push_affected(id_str.clone());
                if let Some(area) = workspace.areas.get(&reducer_area.id)
                    && seen_upserted.insert(("area", id_str.clone()))
                {
                    deltas
                        .upserted_entities
                        .push(entity_record("area", &id_str, area)?);
                }
            }
            StateMutation::DeleteArea(id) => {
                let id_str = id.to_string();
                push_affected(id_str.clone());
                if !workspace.areas.contains_key(id)
                    && seen_deleted.insert(("area", id_str.clone()))
                {
                    deltas.deleted_entities.push(EntityKey {
                        kind: "area".to_string(),
                        id: id_str,
                    });
                }
            }
            StateMutation::UpsertHeading(reducer_heading) => {
                let id_str = reducer_heading.id.to_string();
                push_affected(id_str.clone());
                if let Some(heading) = workspace.headings.get(&reducer_heading.id)
                    && seen_upserted.insert(("heading", id_str.clone()))
                {
                    deltas
                        .upserted_entities
                        .push(entity_record("heading", &id_str, heading)?);
                }
            }
            StateMutation::DeleteHeading(id) => {
                let id_str = id.to_string();
                push_affected(id_str.clone());
                if !workspace.headings.contains_key(id)
                    && seen_deleted.insert(("heading", id_str.clone()))
                {
                    deltas.deleted_entities.push(EntityKey {
                        kind: "heading".to_string(),
                        id: id_str,
                    });
                }
            }
            StateMutation::UpsertChecklistItem(reducer_item) => {
                let id_str = reducer_item.id.to_string();
                push_affected(id_str.clone());
                if let Some(item) = workspace.checklist_items.get(&reducer_item.id)
                    && seen_upserted.insert(("checklist_item", id_str.clone()))
                {
                    deltas
                        .upserted_entities
                        .push(entity_record("checklist_item", &id_str, item)?);
                }
            }
            StateMutation::DeleteChecklistItem(id) => {
                let id_str = id.to_string();
                push_affected(id_str.clone());
                if !workspace.checklist_items.contains_key(id)
                    && seen_deleted.insert(("checklist_item", id_str.clone()))
                {
                    deltas.deleted_entities.push(EntityKey {
                        kind: "checklist_item".to_string(),
                        id: id_str,
                    });
                }
            }
            StateMutation::UpsertTag(reducer_tag) => {
                let id_str = reducer_tag.id.to_string();
                push_affected(id_str.clone());
                if let Some(tag) = workspace.tags.get(&reducer_tag.id)
                    && seen_upserted.insert(("tag", id_str.clone()))
                {
                    deltas
                        .upserted_entities
                        .push(entity_record("tag", &id_str, tag)?);
                }
            }
            StateMutation::DeleteTag(id) => {
                let id_str = id.to_string();
                push_affected(id_str.clone());
                if !workspace.tags.contains_key(id) && seen_deleted.insert(("tag", id_str.clone()))
                {
                    deltas.deleted_entities.push(EntityKey {
                        kind: "tag".to_string(),
                        id: id_str,
                    });
                }
            }
            StateMutation::UpsertReminder(reducer_rem) => {
                let id_str = reducer_rem.id.to_string();
                push_affected(id_str.clone());
                if let Some(rem) = workspace.reminders.get(&reducer_rem.id)
                    && seen_upserted.insert(("reminder", id_str.clone()))
                {
                    deltas
                        .upserted_entities
                        .push(entity_record("reminder", &id_str, rem)?);
                }
            }
            StateMutation::DeleteReminder(id) => {
                let id_str = id.to_string();
                push_affected(id_str.clone());
                if !workspace.reminders.contains_key(id)
                    && seen_deleted.insert(("reminder", id_str.clone()))
                {
                    deltas.deleted_entities.push(EntityKey {
                        kind: "reminder".to_string(),
                        id: id_str,
                    });
                }
            }
            StateMutation::UpsertRepeatTemplate(reducer_tpl) => {
                let id_str = reducer_tpl.id.to_string();
                push_affected(id_str.clone());
                if let Some(tpl) = workspace.repeat_templates.get(&reducer_tpl.id)
                    && seen_upserted.insert(("repeat_template", id_str.clone()))
                {
                    deltas
                        .upserted_entities
                        .push(entity_record("repeat_template", &id_str, tpl)?);
                }
            }
            StateMutation::DeleteRepeatTemplate(id) => {
                let id_str = id.to_string();
                push_affected(id_str.clone());
                if !workspace.repeat_templates.contains_key(id)
                    && seen_deleted.insert(("repeat_template", id_str.clone()))
                {
                    deltas.deleted_entities.push(EntityKey {
                        kind: "repeat_template".to_string(),
                        id: id_str,
                    });
                }
            }
            StateMutation::UpsertOrderEntry(entry) => {
                push_affected(entry.item_id.to_string());
                if !touched_order_contexts.contains(&entry.context) {
                    touched_order_contexts.push(entry.context);
                }
            }
            StateMutation::DeleteOrderEntry { context, item_id } => {
                push_affected(item_id.to_string());
                if !touched_order_contexts.contains(context) {
                    touched_order_contexts.push(*context);
                }
            }
            StateMutation::UpsertExternalRef(reducer_ext) => {
                let id_str = reducer_ext.id.to_string();
                push_affected(id_str.clone());
                if let Some(ext) = workspace.external_refs.get(&reducer_ext.id)
                    && seen_upserted.insert(("external_ref", id_str.clone()))
                {
                    deltas
                        .upserted_entities
                        .push(entity_record("external_ref", &id_str, ext)?);
                }
            }
            StateMutation::DeleteExternalRef(id) => {
                let id_str = id.to_string();
                push_affected(id_str.clone());
                if !workspace.external_refs.contains_key(id)
                    && seen_deleted.insert(("external_ref", id_str.clone()))
                {
                    deltas.deleted_entities.push(EntityKey {
                        kind: "external_ref".to_string(),
                        id: id_str,
                    });
                }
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
                    }
                } else if seen_deleted_heading_links.insert(*heading_id) {
                    deltas.deleted_heading_trash_link_ids.push(*heading_id);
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

    Ok((deltas, affected_ids))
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

#[cfg(test)]
mod tests {
    use opending_core::{
        AreaId, ChecklistItemId, ExternalRefId, ExternalSyncMode, FieldPatch, HeadingId, IanaTz,
        LifecycleState, LocalWallTime, OrderKey, ProjectId, ReminderId, RepeatCadence, RepeatMode,
        RepeatTargetKind, RepeatTemplateId, TaskParent,
    };

    use super::*;

    fn meta(ts: i64) -> ActionMetadata {
        ActionMetadata {
            op_id: OpId::new(),
            actor_id: ActorId::new(),
            actor_type: ActorType::Human,
            timestamp_ms: Timestamp::from_millis(ts),
        }
    }

    #[test]
    fn delete_tag_emits_targeted_entity_and_order_deltas() {
        let mut engine = EngineCore::from_snapshot_json(None).unwrap();
        let tag_id = opending_core::TagId::new();
        let child = opending_core::TagId::new();
        for (id, parent_id) in [(tag_id, None), (child, Some(tag_id))] {
            engine
                .apply_action(
                    DomainAction::UpsertTag {
                        tag_id: id,
                        name: "Context".to_string(),
                        parent_id,
                        shortcut_slot: None,
                    },
                    meta(100),
                    ActorCapabilities::default(),
                    None,
                )
                .unwrap();
        }
        engine
            .apply_action(
                DomainAction::ReorderItem {
                    context: OrderContext::Tags,
                    item_id: tag_id.as_uuid(),
                    position: OrderKey::new("G1").unwrap(),
                },
                meta(200),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        let deletion = meta(300);
        let input = serde_json::json!({"action": {"type": "delete_tag", "tag_id": tag_id}, "meta": deletion});
        let result = engine.apply_action_json(&input.to_string()).unwrap();
        assert_eq!(result.op.action, DomainAction::DeleteTag { tag_id });
        assert_eq!(
            result.entity_deltas.deleted_entities,
            vec![EntityKey {
                kind: "tag".to_string(),
                id: tag_id.to_string(),
            }]
        );
        assert_eq!(result.entity_deltas.upserted_entities.len(), 1);
        let promoted = &result.entity_deltas.upserted_entities[0];
        assert_eq!(promoted.id, child.to_string());
        assert!(promoted.data["parent_id"].is_null());
        assert_eq!(result.entity_deltas.deleted_order_keys, ["tags"]);
        let captured = result.entity_deltas.tag_state_v1.unwrap();
        assert_eq!(captured.deletion_clocks[&tag_id].op_id, deletion.op_id);
        assert_eq!(captured.parent_sources[&tag_id], None);
        assert_eq!(captured.parent_sources[&child], Some(tag_id));
        assert_eq!(
            engine
                .apply_action_json(&input.to_string())
                .unwrap()
                .entity_deltas,
            EntityDeltas::default()
        );
    }

    #[test]
    fn server_tag_clocks_and_sources_govern_pending_upserts_after_reopen() {
        let victim = opending_core::TagId::new();
        let child = opending_core::TagId::new();
        let root = opending_core::TagId::new();
        let owner = UserId::new();
        let deleted = FieldStamp {
            node_id: 7,
            ..FieldStamp::new(
                Timestamp::from_millis(300),
                4,
                meta(0).actor_id,
                meta(0).op_id,
            )
        };
        let parent = FieldStamp {
            timestamp_ms: Timestamp::from_millis(200),
            ..deleted
        };
        let metadata = TagSyncMetadata {
            owner_id: owner,
            deletion_clocks: BTreeMap::from([(victim, deleted)]),
            parent_clocks: BTreeMap::from([(victim, parent), (child, parent)]),
            parent_sources: BTreeMap::from([(victim, None), (child, Some(victim))]),
        };
        let tag = |id| Tag {
            id,
            name: "Context".into(),
            parent_id: None,
            shortcut_slot: None,
            created_at: Timestamp::from_millis(10),
            updated_at: Timestamp::from_millis(200),
        };
        let stale = OpLogEntry {
            meta: meta(200),
            action: DomainAction::UpsertTag {
                tag_id: victim,
                name: "Stale".into(),
                parent_id: Some(root),
                shortcut_slot: None,
            },
            synced: false,
        };
        let mut payload = EngineSnapshotPayload {
            tags: vec![tag(child), tag(root)],
            tag_state_v1: Some(metadata),
            sync_replay_v1: Some(SyncReplay {
                pending: vec![stale.clone()],
                today: CalendarDate::new(2026, 12, 2).unwrap(),
            }),
            ..EngineSnapshotPayload::default()
        };
        let mut engine = EngineCore::from_snapshot_json(None).unwrap();
        engine
            .import_snapshot_json(&serde_json::to_string(&payload).unwrap())
            .unwrap();
        let stored = engine.export_snapshot_json().unwrap();
        assert!(!stored.contains("sync_replay_v1"));
        let mut engine = EngineCore::from_snapshot_json(Some(&stored)).unwrap();
        assert!(!engine.workspace.tags.contains_key(&victim));
        assert_eq!(engine.workspace.tags[&child].parent_id, None);
        let tag_state = engine.tag_state.as_ref().unwrap();
        assert_eq!(tag_state.deletion_clocks[&victim], deleted);
        assert_eq!(tag_state.parent_clocks[&victim], parent);
        assert_eq!(tag_state.parent_sources[&victim], None);

        let result = engine
            .apply_action(stale.action, meta(201), ActorCapabilities::default(), None)
            .unwrap();
        assert_eq!(result.entity_deltas.upserted_entities.len(), 1);
        assert_eq!(
            result.entity_deltas.upserted_entities[0].id,
            child.to_string()
        );
        assert_eq!(engine.workspace.tags[&child].parent_id, Some(root));
        assert!(!engine.workspace.tags.contains_key(&victim));

        // The same owner's older snapshot may still contain the deleted tag.
        payload.tags.push(tag(victim));
        payload.tag_state_v1 = engine.tag_state.clone();
        payload.sync_replay_v1 = None;
        engine
            .import_snapshot_json(&serde_json::to_string(&payload).unwrap())
            .unwrap();
        assert_eq!(engine.workspace.tags[&child].parent_id, Some(root));
        assert!(!engine.workspace.tags.contains_key(&victim));
    }

    #[test]
    fn task_lifecycle_planning_and_views_work_end_to_end() {
        let mut engine = EngineCore::from_snapshot_json(None).unwrap();
        let user_id = UserId::new();
        let task_id = TaskId::new();
        let today = CalendarDate::new(2026, 11, 27).unwrap();
        let tomorrow = today.add_days(1).unwrap();

        // CreateTask in Inbox
        let created = engine
            .apply_action(
                DomainAction::CreateTask {
                    task_id,
                    title: "Draft persistence spike".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: Some(25),
                    assignee_id: None,
                    source_url: None,
                    tag_ids: vec![],
                },
                meta(1000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert_eq!(created.affected_ids, vec![task_id.to_string()]);
        assert_eq!(created.entity_deltas.upserted_entities.len(), 1);
        assert_eq!(created.entity_deltas.upserted_entities[0].kind, "task");

        let inbox = engine.query_view(&ViewQuery {
            view: ViewKind::Inbox,
            today: Some(today),
            user_id: Some(user_id),
        });
        assert_eq!(inbox.tasks.len(), 1);
        assert_eq!(inbox.counts.inbox, 1);

        // UpdateTaskContent
        engine
            .apply_action(
                DomainAction::UpdateTaskContent {
                    task_id,
                    title: Some("Finish persistence spike".to_string()),
                    notes: Some("IndexedDB + WASM".to_string()),
                    assignee_id: FieldPatch::Set(user_id),
                    source_url: FieldPatch::Unchanged,
                },
                meta(2000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert_eq!(engine.snapshot().tasks[0].title, "Finish persistence spike");
        assert_eq!(engine.snapshot().tasks[0].assignee_id, Some(user_id));

        // AssignPersonalPlan -> Today + This Evening
        let plan_res = engine
            .apply_action(
                DomainAction::AssignPersonalPlan {
                    user_id,
                    task_id,
                    planning: PlanningBucket::Scheduled(today),
                    evening_intent: true,
                    today_order: FieldPatch::Set(OrderKey::new("a0").unwrap()),
                },
                meta(3000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert_eq!(plan_res.entity_deltas.upserted_user_plans.len(), 1);

        let today_view = engine.query_view(&ViewQuery {
            view: ViewKind::Today,
            today: Some(today),
            user_id: Some(user_id),
        });
        assert_eq!(today_view.tasks.len(), 1);
        assert_eq!(today_view.user_task_plans.len(), 1);
        assert!(today_view.user_task_plans[0].evening_intent);

        // Reschedule to tomorrow -> moves to Upcoming
        engine
            .apply_action(
                DomainAction::AssignPersonalPlan {
                    user_id,
                    task_id,
                    planning: PlanningBucket::Scheduled(tomorrow),
                    evening_intent: false,
                    today_order: FieldPatch::Clear,
                },
                meta(3500),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        let upcoming = engine.query_view(&ViewQuery {
            view: ViewKind::Upcoming,
            today: Some(today),
            user_id: Some(user_id),
        });
        assert_eq!(upcoming.tasks.len(), 1);
        assert_eq!(upcoming.counts.today, 0);
        assert_eq!(upcoming.counts.upcoming, 1);

        // Complete, Cancel, Reopen, Trash, Restore
        engine
            .apply_action(
                DomainAction::CompleteTask {
                    task_id,
                    completed_by: user_id,
                },
                meta(4000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert!(matches!(
            engine.snapshot().tasks[0].lifecycle,
            LifecycleState::Completed { .. }
        ));

        engine
            .apply_action(
                DomainAction::ReopenTask { task_id },
                meta(5000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert_eq!(engine.snapshot().tasks[0].lifecycle, LifecycleState::Open);

        engine
            .apply_action(
                DomainAction::CancelTask { task_id },
                meta(6000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert!(matches!(
            engine.snapshot().tasks[0].lifecycle,
            LifecycleState::Canceled { .. }
        ));

        engine
            .apply_action(
                DomainAction::TrashTask { task_id },
                meta(7000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert_eq!(
            engine
                .query_view(&ViewQuery {
                    view: ViewKind::Trash,
                    today: Some(today),
                    user_id: Some(user_id),
                })
                .tasks
                .len(),
            1
        );

        engine
            .apply_action(
                DomainAction::RestoreTask { task_id },
                meta(8000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert!(engine.snapshot().tasks[0].trashed_at.is_none());
    }

    #[test]
    fn area_project_and_snapshot_export_import_roundtrip() {
        let mut engine = EngineCore::from_snapshot_json(None).unwrap();
        let area_id = AreaId::new();
        let project_id = ProjectId::new();

        engine
            .apply_action(
                DomainAction::CreateArea {
                    area_id,
                    name: "Work".to_string(),
                    tag_ids: vec![],
                },
                meta(1000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        engine
            .apply_action(
                DomainAction::CreateProject {
                    project_id,
                    title: "M0 Foundation".to_string(),
                    notes: "Core + WASM".to_string(),
                    area_id: Some(area_id),
                    planning: PlanningBucket::Active,
                    deadline: None,
                    tag_ids: vec![],
                },
                meta(2000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        let exported = engine.export_snapshot_json().unwrap();
        let mut hydrated = EngineCore::from_snapshot_json(Some(&exported)).unwrap();
        assert_eq!(hydrated.snapshot(), engine.snapshot());

        let summary = hydrated.import_snapshot_json(&exported).unwrap();
        assert_eq!(summary.areas, 1);
        assert_eq!(summary.projects, 1);
    }

    #[test]
    fn apply_action_json_accepts_bare_action_and_enforces_validation() {
        let mut engine = EngineCore::from_snapshot_json(None).unwrap();
        let area_json = serde_json::json!({
            "type": "create_area",
            "area_id": AreaId::new(),
            "name": "   ",
            "tag_ids": []
        })
        .to_string();

        let err = engine.apply_action_json(&area_json).unwrap_err();
        assert!(matches!(err, DomainError::InvalidInput(_)));

        let valid_task_json = serde_json::json!({
            "type": "create_task",
            "task_id": TaskId::new(),
            "title": "Bare action task",
            "notes": "",
            "processing": "inbox",
            "parent": null,
            "deadline": null,
            "effort_minutes": null,
            "assignee_id": null,
            "source_url": null,
            "tag_ids": []
        })
        .to_string();
        let res = engine.apply_action_json(&valid_task_json).unwrap();
        assert_eq!(res.affected_ids.len(), 1);
        assert_eq!(engine.snapshot().tasks.len(), 1);
    }

    #[test]
    fn heading_crud_and_move_task_into_heading_emit_deltas_and_preserve_invariants() {
        let mut engine = EngineCore::from_snapshot_json(None).unwrap();
        let project_id = ProjectId::new();
        let heading_id = HeadingId::new();
        let task_id = TaskId::new();

        engine
            .apply_action(
                DomainAction::CreateProject {
                    project_id,
                    title: "Launch".to_string(),
                    notes: String::new(),
                    area_id: None,
                    planning: PlanningBucket::Active,
                    deadline: None,
                    tag_ids: vec![],
                },
                meta(1000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        let created_heading = engine
            .apply_action(
                DomainAction::CreateHeading {
                    heading_id,
                    project_id,
                    title: "Phase 1".to_string(),
                },
                meta(2000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert_eq!(created_heading.affected_ids, vec![heading_id.to_string()]);
        assert_eq!(created_heading.entity_deltas.upserted_entities.len(), 1);
        assert_eq!(
            created_heading.entity_deltas.upserted_entities[0].kind,
            "heading"
        );
        assert_eq!(engine.snapshot().headings.len(), 1);
        assert_eq!(engine.snapshot().headings[0].title, "Phase 1");

        engine
            .apply_action(
                DomainAction::CreateTask {
                    task_id,
                    title: "Draft announcement".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Processed,
                    parent: Some(TaskParent::Project {
                        project_id,
                        heading_id: None,
                    }),
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: vec![],
                },
                meta(2500),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        let moved = engine
            .apply_action(
                DomainAction::MoveTask {
                    task_id,
                    parent: Some(TaskParent::Project {
                        project_id,
                        heading_id: Some(heading_id),
                    }),
                    processing: ProcessingState::Processed,
                },
                meta(3000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert_eq!(moved.affected_ids, vec![task_id.to_string()]);
        assert_eq!(
            engine.snapshot().tasks[0].parent,
            Some(TaskParent::Project {
                project_id,
                heading_id: Some(heading_id),
            })
        );

        let renamed = engine
            .apply_action(
                DomainAction::RenameHeading {
                    heading_id,
                    title: "Phase One".to_string(),
                },
                meta(4000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert_eq!(renamed.entity_deltas.upserted_entities[0].kind, "heading");
        assert_eq!(engine.snapshot().headings[0].title, "Phase One");

        let archived = engine
            .apply_action(
                DomainAction::ArchiveHeading { heading_id },
                meta(5000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert_eq!(archived.entity_deltas.upserted_entities[0].kind, "heading");
        assert!(engine.snapshot().headings[0].archived_at.is_some());

        let unarchived = engine
            .apply_action(
                DomainAction::UnarchiveHeading { heading_id },
                meta(6000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert_eq!(
            unarchived.entity_deltas.upserted_entities[0].kind,
            "heading"
        );
        assert!(engine.snapshot().headings[0].archived_at.is_none());
    }

    #[test]
    fn checklists_reminders_repeats_external_refs_and_convert_task_work_in_wasm_engine() {
        let mut engine = EngineCore::from_snapshot_json(None).unwrap();
        let task_id = TaskId::new();
        let item_id = ChecklistItemId::new();
        let reminder_id = ReminderId::new();
        let template_id = RepeatTemplateId::new();
        let ext_id = ExternalRefId::new();
        let new_project_id = ProjectId::new();

        engine
            .apply_action(
                DomainAction::CreateTask {
                    task_id,
                    title: "Ship release".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Processed,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: vec![],
                },
                meta(1000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        let step = engine
            .apply_action(
                DomainAction::UpsertChecklistItem {
                    item_id,
                    task_id,
                    text: "Run smoke tests".to_string(),
                    completed: false,
                },
                meta(2000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert_eq!(
            step.entity_deltas.upserted_entities[0].kind,
            "checklist_item"
        );

        engine
            .apply_action(
                DomainAction::ToggleChecklistItem {
                    item_id,
                    completed: true,
                },
                meta(2100),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert!(engine.snapshot().checklist_items[0].completed);

        let rem = engine
            .apply_action(
                DomainAction::UpsertReminder {
                    reminder_id,
                    task_id,
                    time: LocalWallTime::new(9, 30).unwrap(),
                    timezone: IanaTz::new("UTC").unwrap(),
                },
                meta(2200),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert_eq!(rem.entity_deltas.upserted_entities[0].kind, "reminder");

        engine
            .apply_action(
                DomainAction::SnoozeReminder {
                    reminder_id,
                    until: Timestamp::from_millis(5000),
                },
                meta(2300),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        engine
            .apply_action(
                DomainAction::DismissReminder { reminder_id },
                meta(2400),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        let ext = engine
            .apply_action(
                DomainAction::UpsertExternalRef {
                    external_ref_id: ext_id,
                    task_id,
                    provider: "github".to_string(),
                    external_id: "123".to_string(),
                    external_url: "https://github.com/org/repo/issues/123".to_string(),
                    remote_status: Some("open".to_string()),
                    sync_mode: ExternalSyncMode::LinkOnly,
                },
                meta(2500),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert_eq!(ext.entity_deltas.upserted_entities[0].kind, "external_ref");

        let tpl = engine
            .apply_action(
                DomainAction::UpsertRepeatTemplate {
                    template_id,
                    target_kind: RepeatTargetKind::Task,
                    title: "Weekly review".to_string(),
                    notes: String::new(),
                    parent: None,
                    mode: RepeatMode::FixedSchedule,
                    cadence: RepeatCadence::Daily { interval: 1 },
                    deadline_offset_days: None,
                    reminder_time: None,
                    end_date: None,
                },
                meta(2600),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert_eq!(
            tpl.entity_deltas.upserted_entities[0].kind,
            "repeat_template"
        );

        engine
            .apply_action(
                DomainAction::PauseRepeatTemplate {
                    template_id,
                    paused: true,
                },
                meta(2700),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        engine
            .apply_action(
                DomainAction::StopRepeatTemplate { template_id },
                meta(2800),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        let deleted_step = engine
            .apply_action(
                DomainAction::DeleteChecklistItem { item_id },
                meta(2900),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert_eq!(deleted_step.entity_deltas.deleted_entities.len(), 1);
        assert_eq!(
            deleted_step.entity_deltas.deleted_entities[0].kind,
            "checklist_item"
        );

        let converted = engine
            .apply_action(
                DomainAction::ConvertTaskToProject {
                    task_id,
                    new_project_id,
                    area_id: None,
                },
                meta(3000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert!(
            converted
                .entity_deltas
                .upserted_entities
                .iter()
                .any(|e| e.kind == "project" && e.id == new_project_id.to_string())
        );
        assert!(
            engine
                .snapshot()
                .projects
                .iter()
                .any(|p| p.id == new_project_id)
        );
    }

    #[test]
    fn heading_trash_restore_purge_deltas_and_snapshot_hydration_roundtrip() {
        let mut engine = EngineCore::from_snapshot_json(None).unwrap();
        let project_id = ProjectId::new();
        let heading_id = HeadingId::new();
        let task_id = TaskId::new();

        engine
            .apply_action(
                DomainAction::CreateProject {
                    project_id,
                    title: "Roadmap".to_string(),
                    notes: String::new(),
                    area_id: None,
                    planning: PlanningBucket::Active,
                    deadline: None,
                    tag_ids: vec![],
                },
                meta(1000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        engine
            .apply_action(
                DomainAction::CreateHeading {
                    heading_id,
                    project_id,
                    title: "Archive Me".to_string(),
                },
                meta(2000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        engine
            .apply_action(
                DomainAction::CreateTask {
                    task_id,
                    title: "Linked task".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Processed,
                    parent: Some(TaskParent::Project {
                        project_id,
                        heading_id: Some(heading_id),
                    }),
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: vec![],
                },
                meta(3000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        engine
            .apply_action(
                DomainAction::ArchiveHeading { heading_id },
                meta(4000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        let trashed = engine
            .apply_action(
                DomainAction::TrashHeading {
                    heading_id,
                    trash_open_tasks: true,
                },
                meta(5000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert_eq!(
            trashed.entity_deltas.upserted_heading_trash_links,
            vec![HeadingTrashLinkRecord {
                heading_id,
                task_ids: vec![task_id],
            }]
        );
        assert!(
            trashed
                .entity_deltas
                .deleted_heading_trash_link_ids
                .is_empty()
        );
        assert_eq!(
            engine.snapshot().headings[0].trashed_at,
            Some(Timestamp::from_millis(5000))
        );
        assert_eq!(
            engine.snapshot().tasks[0].trashed_at,
            Some(Timestamp::from_millis(5000))
        );

        // Export & re-hydrate into a fresh EngineCore and verify RestoreHeading cascades.
        let exported = engine.export_snapshot_json().unwrap();
        let mut hydrated = EngineCore::from_snapshot_json(Some(&exported)).unwrap();
        assert_eq!(
            hydrated.heading_trash_links().get(&heading_id),
            Some(&vec![task_id])
        );
        assert_eq!(
            hydrated.snapshot().headings[0].trashed_at,
            Some(Timestamp::from_millis(5000))
        );

        let restored = hydrated
            .apply_action(
                DomainAction::RestoreHeading { heading_id },
                meta(6000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        assert_eq!(
            restored.entity_deltas.deleted_heading_trash_link_ids,
            vec![heading_id]
        );
        assert!(hydrated.heading_trash_links().is_empty());
        assert_eq!(hydrated.snapshot().headings[0].trashed_at, None);
        assert_eq!(hydrated.snapshot().tasks[0].trashed_at, None);

        // Trash again and permanently purge the heading.
        hydrated
            .apply_action(
                DomainAction::TrashHeading {
                    heading_id,
                    trash_open_tasks: true,
                },
                meta(7000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();
        let purged = hydrated
            .apply_action(
                DomainAction::PurgeTrashed {
                    target: opending_core::PurgeTarget::Heading(heading_id),
                },
                meta(8000),
                ActorCapabilities {
                    allow_permanent_purge: true,
                },
                None,
            )
            .unwrap();
        assert!(
            purged
                .entity_deltas
                .deleted_entities
                .iter()
                .any(|k| { k.kind == "heading" && k.id == heading_id.to_string() })
        );
        assert_eq!(
            purged.entity_deltas.deleted_heading_trash_link_ids,
            vec![heading_id]
        );
        assert!(hydrated.snapshot().headings.is_empty());
        assert!(hydrated.heading_trash_links().is_empty());

        // Legacy snapshot JSON without `heading_trash_links` or `heading.trashed_at` hydrates cleanly.
        let legacy_json = serde_json::json!({
            "tasks": [],
            "user_task_plans": [],
            "projects": [],
            "areas": [],
            "headings": [{
                "id": heading_id,
                "project_id": project_id,
                "title": "Legacy",
                "archived_at": null,
                "created_at": 1000,
                "updated_at": 1000
            }],
            "checklist_items": [],
            "tags": [],
            "reminders": [],
            "repeat_templates": [],
            "order_entries": [],
            "external_refs": [],
            "share_grants": []
        })
        .to_string();
        let legacy_engine = EngineCore::from_snapshot_json(Some(&legacy_json)).unwrap();
        assert!(legacy_engine.heading_trash_links().is_empty());
        assert_eq!(legacy_engine.snapshot().headings[0].trashed_at, None);
    }
}
