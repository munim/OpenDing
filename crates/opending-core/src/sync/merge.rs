//! Deterministic field-level LWW merge engine, tombstones, RBAC enforcement,
//! Personal Today Overlay isolation, and idempotent remote op-log application.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::action::{
    ActionMetadata, ActorCapabilities, DomainAction, FieldPatch, PurgeTarget, TagTarget,
};
use crate::calendar::CalendarDate;
use crate::error::DomainError;
use crate::model::{
    Area, AreaId, ChecklistItem, ChecklistItemId, ExternalRef, Heading, HeadingId, LifecycleState,
    OpId, OrderContext, OrderEntry, PlanningBucket, ProcessingState, Project, ProjectId, Reminder,
    ReminderState, RepeatTemplate, RepeatTemplateId, ShareRole, ShareScope, Snapshot, Tag, TagId,
    Task, TaskId, TaskParent, Timestamp, UserId, UserTaskPlan,
};
use crate::order::rebalance_keys;
use crate::reducer::{LoggingPolicy, WorkspaceState};
use crate::sync::hlc::{FieldStamp, HlcClock, HlcError, HlcTimestamp};
use crate::sync::notes_merge::NoteMergeState;
use crate::wire::{
    ApiError, OpEnvelope, PROTOCOL_VERSION, PushOpStatus, SyncPushAck, TagSyncMetadata,
};

#[path = "project_completion.rs"]
mod project_completion;
pub use project_completion::{
    CompletionChange, ProjectLifecycle, TaskLifecycle, UndoProjectCompletion,
};

/// Default tombstone retention window in days before compaction may drop purged tombstones.
pub const DEFAULT_TOMBSTONE_RETENTION_DAYS: u32 = 90;

/// Milliseconds in a single UTC day (`24 * 60 * 60 * 1000`).
pub const MS_PER_DAY: i64 = 86_400_000;

/// Fixed UUIDv5 namespace for deriving composite sync entity keys (`UserTaskPlan`, `OrderEntry`).
const OPENDING_SYNC_NAMESPACE: Uuid = Uuid::from_bytes([
    0x6f, 0x70, 0x65, 0x6e, 0x64, 0x69, 0x6e, 0x67, 0x80, 0x04, 0x73, 0x79, 0x6e, 0x63, 0x00, 0x01,
]);

/// Domain entity kind tracked in per-field LWW clocks, tombstones, and note merge state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    /// [`Task`] entity.
    Task,
    /// [`Project`] entity.
    Project,
    /// [`Area`] entity.
    Area,
    /// [`Heading`] entity.
    Heading,
    /// [`ChecklistItem`] entity.
    ChecklistItem,
    /// [`Tag`] entity.
    Tag,
    /// [`Reminder`] entity.
    Reminder,
    /// [`RepeatTemplate`] entity.
    RepeatTemplate,
    /// Per-user [`UserTaskPlan`] overlay entity.
    UserTaskPlan,
    /// Manual [`OrderEntry`] entity.
    OrderEntry,
    /// External integration [`ExternalRef`] entity.
    ExternalRef,
}

impl EntityKind {
    /// Returns the canonical snake_case label for diagnostics and error payloads.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Project => "project",
            Self::Area => "area",
            Self::Heading => "heading",
            Self::ChecklistItem => "checklist_item",
            Self::Tag => "tag",
            Self::Reminder => "reminder",
            Self::RepeatTemplate => "repeat_template",
            Self::UserTaskPlan => "user_task_plan",
            Self::OrderEntry => "order_entry",
            Self::ExternalRef => "external_ref",
        }
    }
}

/// Fine-grained field identifier for deterministic per-field Last-Write-Wins (LWW) merging.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKey {
    /// Entity title (`Task`, `Project`, `Heading`, `RepeatTemplate`).
    Title,
    /// Entity name (`Area`, `Tag`).
    Name,
    /// Checklist item text.
    Text,
    /// Markdown notes (`Task`, `Project`, `RepeatTemplate`).
    Notes,
    /// Hard calendar deadline (`Task`, `Project`).
    Deadline,
    /// Effort estimate in minutes (`Task`).
    EffortMinutes,
    /// Task assignee (`Task`).
    AssigneeId,
    /// Structural parent (`Task`, `RepeatTemplate`).
    Parent,
    /// Owning area (`Project`).
    AreaId,
    /// Owning project (`Heading`).
    ProjectId,
    /// Inbox vs Processed state (`Task`).
    Processing,
    /// Lifecycle state (`Open`, `Completed`, `Canceled`) and coupled `completed_by`.
    Lifecycle,
    /// Checklist item completion flag.
    Completed,
    /// Logbook archival timestamp (`Task`, `Project`).
    LoggedAt,
    /// Soft-trash timestamp (`Task`, `Project`).
    TrashedAt,
    /// Heading archive timestamp (`Heading`).
    ArchivedAt,
    /// Planning bucket (`Project`, `UserTaskPlan`).
    Planning,
    /// "This Evening" intent flag (`Project`, `UserTaskPlan`).
    EveningIntent,
    /// Personal Today ordering key (`UserTaskPlan`).
    TodayOrder,
    /// Source URL (`Task`).
    SourceUrl,
    /// Direct tag list (`Task`, `Project`, `Area`).
    TagIds,
    /// Parent tag (`Tag`).
    ParentId,
    /// Keyboard shortcut slot (`Tag`).
    ShortcutSlot,
    /// Lexorank ordering position (`OrderEntry`).
    Position,
    /// Reminder local wall-clock time (`Reminder`).
    Time,
    /// Reminder IANA timezone (`Reminder`).
    Timezone,
    /// Reminder state (`Pending`, `Dismissed`, `Snoozed`).
    ReminderState,
    /// Repeat template target kind.
    TargetKind,
    /// Repeat template scheduling mode.
    Mode,
    /// Repeat template cadence.
    Cadence,
    /// Repeat template deadline offset days.
    DeadlineOffsetDays,
    /// Repeat template reminder time.
    ReminderTime,
    /// Repeat template end date.
    EndDate,
    /// Repeat template paused flag.
    Paused,
    /// Repeat template stopped timestamp.
    StoppedAt,
    /// External reference provider key.
    Provider,
    /// External reference provider entity ID.
    ExternalId,
    /// External reference canonical URL.
    ExternalUrl,
    /// External reference remote status.
    RemoteStatus,
    /// External reference sync mode.
    SyncMode,
    /// External reference last synced timestamp.
    LastSyncedAt,
    /// Deletion marker for remove-wins entities (`ChecklistItem`, `Tag`).
    Deleted,
    /// Entity-level creation metadata (`created_at` / `created_by`) using earliest-stamp wins.
    CreatedMeta,
    /// Entity-level audit metadata (`updated_at` / `updated_by`).
    UpdatedMeta,
}

/// Soft-trash and permanent purge tombstone record preventing zombie resurrection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TombstoneRecord {
    /// Timestamp when the entity was moved to recoverable Trash, if any.
    pub trashed_at: Option<Timestamp>,
    /// Timestamp when the entity was permanently purged (irreversible).
    pub purged_at: Option<Timestamp>,
    /// HLC timestamp of the tombstone transition.
    pub tombstone_hlc: HlcTimestamp,
}

impl TombstoneRecord {
    /// Returns `true` once the entity has been permanently purged.
    #[must_use]
    pub const fn is_purged(&self) -> bool {
        self.purged_at.is_some()
    }
}

/// Execution policy and context evaluated during [`apply_remote_ops`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncApplyContext {
    /// Capability flags for privileged operations (e.g., agent permanent purge).
    pub capabilities: ActorCapabilities,
    /// Optional local calendar "today" date for strict `evening_intent` validation.
    pub today: Option<CalendarDate>,
    /// When `true`, rejects all [`DomainAction::PurgeTrashed`] permanent purges with `permission_denied`.
    pub forbid_hard_delete: bool,
    /// Optional local physical wall-clock time (UTC epoch ms) for enforcing HLC drift guards.
    pub now_ms: Option<u64>,
}

/// Result of applying a single [`OpEnvelope`] to [`SyncState`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpApplyResult {
    /// Echoed operation idempotency key from [`OpEnvelope::op_id`].
    pub op_id: OpId,
    /// Assigned server cursor sequence (`0` when rejected before sequencing).
    pub server_seq: u64,
    /// Application outcome (`applied`, `duplicate`, or `rejected`).
    pub status: PushOpStatus,
    /// Structured error payload when `status == PushOpStatus::Rejected`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    /// Whether a 3-way Markdown note merge encountered overlapping conflicting lines.
    pub note_had_conflict: bool,
}

impl OpApplyResult {
    /// Converts this sync result into a wire-level [`SyncPushAck`].
    #[must_use]
    pub fn to_push_ack(&self) -> SyncPushAck {
        SyncPushAck {
            op_id: self.op_id,
            server_seq: self.server_seq,
            status: self.status,
            error: self.error.clone(),
        }
    }
}

/// Per-heading trash/restore/purge cascade event recorded for order-independent replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum HeadingTrashOp {
    Trash {
        project_id: ProjectId,
        trash_open_tasks: bool,
        actor: UserId,
    },
    Restore {
        actor: UserId,
    },
    Purged,
}

/// Direct (non-cascade) task trash-state transition recorded for order-independent replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum TaskTrashedDirectOp {
    Initial,
    Trash(Timestamp),
    Restore,
}

/// Baseline cascade-relevant task state lazily captured before the first op mutates a
/// hydrated task (so externally loaded persisted `field_clocks` are respected).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TaskInitialCascadeState {
    parent: Option<TaskParent>,
    parent_stamp: Option<FieldStamp>,
    is_open: bool,
    lifecycle_stamp: Option<FieldStamp>,
    is_logged: bool,
    logged_stamp: Option<FieldStamp>,
    trashed_at: Option<Timestamp>,
    trashed_stamp: Option<FieldStamp>,
    linked_heading: Option<HeadingId>,
}

/// Per-task direct timeline for fields participating in heading trash/restore cascades.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct TaskCascadeHistory {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    initial: Option<TaskInitialCascadeState>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    parent_writes: BTreeMap<FieldStamp, Option<TaskParent>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    lifecycle_open_writes: BTreeMap<FieldStamp, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    logged_writes: BTreeMap<FieldStamp, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    trashed_writes: BTreeMap<FieldStamp, TaskTrashedDirectOp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direct_updated_meta: Option<(FieldStamp, UserId)>,
}

impl TaskCascadeHistory {
    fn touches_heading(&self, heading_id: HeadingId) -> bool {
        if let Some(init) = &self.initial {
            if init.linked_heading == Some(heading_id) {
                return true;
            }
            if matches!(
                init.parent,
                Some(TaskParent::Project {
                    heading_id: Some(h),
                    ..
                }) if h == heading_id
            ) {
                return true;
            }
        }
        self.parent_writes.values().any(|parent| {
            matches!(
                parent,
                Some(TaskParent::Project {
                    heading_id: Some(h),
                    ..
                }) if *h == heading_id
            )
        })
    }
}

/// Order-independent causal journal enabling exact commutativity and local-reducer parity
/// for cascading [`DomainAction::TrashHeading`] and [`DomainAction::RestoreHeading`] merges.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct HeadingTrashJournal {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    heading_ops: BTreeMap<HeadingId, BTreeMap<FieldStamp, HeadingTrashOp>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    tasks: BTreeMap<TaskId, TaskCascadeHistory>,
}

impl HeadingTrashJournal {
    fn is_empty(&self) -> bool {
        self.heading_ops.is_empty() && self.tasks.is_empty()
    }
}

/// Full deterministic sync replica state wrapping [`WorkspaceState`] together with per-field
/// LWW clocks, idempotent op deduplication, tombstones, and commutative Markdown note states.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    /// Materialized domain state.
    pub workspace: WorkspaceState,
    /// Per-field LWW version stamps keyed by `(EntityKind, entity_uuid, FieldKey)`.
    pub field_clocks: BTreeMap<(EntityKind, Uuid, FieldKey), FieldStamp>,
    /// Deduplication map recording applied `op_id` -> assigned `server_seq`.
    pub applied_ops: BTreeMap<OpId, u64>,
    /// Monotonic server cursor sequence counter.
    pub server_cursor: u64,
    /// Per-entity soft-trash and permanent purge tombstones.
    pub tombstones: BTreeMap<(EntityKind, Uuid), TombstoneRecord>,
    /// Per-task and per-project Markdown note ancestor & concurrent revision states.
    pub note_states: BTreeMap<(EntityKind, Uuid), NoteMergeState>,
    /// Local Hybrid Logical Clock.
    pub hlc: HlcClock,
    /// Causal heading-trash/restore cascade journal ensuring commutative out-of-order replay.
    #[serde(default, skip_serializing_if = "HeadingTrashJournal::is_empty")]
    heading_trash_journal: HeadingTrashJournal,
    /// Winning parent assignments for deleted tags and for live tags whose parent is projected.
    /// The materialized parent cannot stand in for the direct value governed by `ParentId`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    tag_parent_sources: BTreeMap<TagId, Option<TagId>>,
}

impl SyncState {
    /// Creates an empty [`SyncState`] with default HLC and zero cursor.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Hydrates a [`SyncState`] from a serialized [`Snapshot`], seeding per-field LWW clocks,
    /// Markdown note base states, and soft-trash tombstone records.
    #[must_use]
    pub fn from_snapshot(snapshot: Snapshot) -> Self {
        Self::from_workspace(WorkspaceState::from_snapshot(snapshot))
    }

    /// Hydrates a [`SyncState`] from an existing [`WorkspaceState`].
    #[must_use]
    pub fn from_workspace(workspace: WorkspaceState) -> Self {
        let mut state = Self {
            workspace,
            ..Self::default()
        };
        state.seed_metadata_from_workspace();
        state
    }

    /// Restores the persisted direct parent assignments of deleted and projected live tags.
    #[must_use]
    pub fn with_tag_parent_sources(mut self, sources: BTreeMap<TagId, Option<TagId>>) -> Self {
        self.tag_parent_sources = sources;
        self
    }

    /// Direct parent assignments that cannot be recovered from materialized tags.
    #[must_use]
    pub fn tag_parent_sources(&self) -> &BTreeMap<TagId, Option<TagId>> {
        &self.tag_parent_sources
    }

    /// Sets the starting `server_cursor` (useful for continuing a cursor sequence across batches).
    #[must_use]
    pub const fn with_server_cursor(mut self, server_cursor: u64) -> Self {
        self.server_cursor = server_cursor;
        self
    }

    /// Configures this replica's [`HlcClock`].
    #[must_use]
    pub fn with_hlc(mut self, hlc: HlcClock) -> Self {
        self.hlc = hlc;
        self
    }

    /// Explicitly sets the common ancestor Markdown note for a task or project.
    pub fn set_note_base(&mut self, kind: EntityKind, entity_id: Uuid, base_note: String) {
        self.note_states
            .entry((kind, entity_id))
            .and_modify(|s| s.set_base(base_note.clone()))
            .or_insert_with(|| NoteMergeState::new(base_note));
    }

    /// Returns `true` if `op_id` has already been applied to this sync state.
    #[must_use]
    pub fn is_op_applied(&self, op_id: OpId) -> bool {
        self.applied_ops.contains_key(&op_id)
    }

    /// Returns `true` if `(kind, entity_id)` has a permanent purge tombstone.
    #[must_use]
    pub fn is_purged(&self, kind: EntityKind, entity_id: Uuid) -> bool {
        self.tombstones
            .get(&(kind, entity_id))
            .is_some_and(TombstoneRecord::is_purged)
    }

    /// Returns all [`OrderEntry`] records for `context` sorted deterministically by
    /// `(position, item_id)` so lexorank ties always break identically across replicas.
    #[must_use]
    pub fn ordered_entries(&self, context: OrderContext) -> Vec<OrderEntry> {
        let mut entries: Vec<OrderEntry> = self
            .workspace
            .order_entries
            .values()
            .filter(|e| e.context == context)
            .cloned()
            .collect();
        entries.sort_by(compare_order_entries);
        entries
    }

    /// Compacts permanent purge tombstones older than `retention_days` relative to `now_ms`.
    ///
    /// Soft-trashed entities and deleted tags are never compacted. Tag tombstones and
    /// parent sources are still needed to project late references. Returns the number
    /// of expired permanent tombstones removed.
    pub fn compact_tombstones(&mut self, now_ms: Timestamp, retention_days: u32) -> usize {
        let retention_ms = i64::from(retention_days).saturating_mul(MS_PER_DAY);
        let expired: Vec<(EntityKind, Uuid)> = self
            .tombstones
            .iter()
            .filter_map(|(&key, rec)| {
                if key.0 == EntityKind::Tag {
                    return None;
                }
                let purged_at = rec.purged_at?;
                let age_ms = now_ms.as_millis().saturating_sub(purged_at.as_millis());
                if age_ms >= retention_ms {
                    Some(key)
                } else {
                    None
                }
            })
            .collect();

        let count = expired.len();
        for (kind, id) in expired {
            self.tombstones.remove(&(kind, id));
            self.note_states.remove(&(kind, id));
            self.field_clocks
                .retain(|&(k, eid, _), _| !(k == kind && eid == id));
            match kind {
                EntityKind::Heading => {
                    self.heading_trash_journal
                        .heading_ops
                        .remove(&HeadingId::from_uuid(id));
                }
                EntityKind::Task => {
                    self.heading_trash_journal
                        .tasks
                        .remove(&TaskId::from_uuid(id));
                }
                _ => {}
            }
        }
        count
    }

    /// Exports the current materialized state as a deterministic [`Snapshot`].
    #[must_use]
    pub fn to_snapshot(&self) -> Snapshot {
        self.workspace.to_snapshot()
    }

    fn seed_metadata_from_workspace(&mut self) {
        let tasks: Vec<Task> = self.workspace.tasks.values().cloned().collect();
        for task in tasks {
            let id = Uuid::from(task.id);
            let stamp = FieldStamp::initial(task.updated_at);
            self.seed_task_clocks(id, stamp);
            self.field_clocks.insert(
                (EntityKind::Task, id, FieldKey::CreatedMeta),
                FieldStamp::initial(task.created_at),
            );
            self.note_states
                .insert((EntityKind::Task, id), NoteMergeState::new(task.notes));
            if let Some(trashed_at) = task.trashed_at {
                self.tombstones.insert(
                    (EntityKind::Task, id),
                    TombstoneRecord {
                        trashed_at: Some(trashed_at),
                        purged_at: None,
                        tombstone_hlc: HlcTimestamp::from_timestamp(trashed_at, 0, 0),
                    },
                );
            }
        }

        let projects: Vec<Project> = self.workspace.projects.values().cloned().collect();
        for project in projects {
            let id = Uuid::from(project.id);
            let stamp = FieldStamp::initial(project.updated_at);
            self.seed_project_clocks(id, stamp);
            self.field_clocks.insert(
                (EntityKind::Project, id, FieldKey::CreatedMeta),
                FieldStamp::initial(project.created_at),
            );
            self.note_states.insert(
                (EntityKind::Project, id),
                NoteMergeState::new(project.notes),
            );
            if let Some(trashed_at) = project.trashed_at {
                self.tombstones.insert(
                    (EntityKind::Project, id),
                    TombstoneRecord {
                        trashed_at: Some(trashed_at),
                        purged_at: None,
                        tombstone_hlc: HlcTimestamp::from_timestamp(trashed_at, 0, 0),
                    },
                );
            }
        }

        let areas: Vec<Area> = self.workspace.areas.values().cloned().collect();
        for area in areas {
            let id = Uuid::from(area.id);
            let stamp = FieldStamp::initial(area.updated_at);
            for field in [FieldKey::Name, FieldKey::TagIds, FieldKey::UpdatedMeta] {
                self.field_clocks
                    .insert((EntityKind::Area, id, field), stamp);
            }
            self.field_clocks.insert(
                (EntityKind::Area, id, FieldKey::CreatedMeta),
                FieldStamp::initial(area.created_at),
            );
        }

        let headings: Vec<Heading> = self.workspace.headings.values().cloned().collect();
        for heading in headings {
            let id = Uuid::from(heading.id);
            let stamp = FieldStamp::initial(heading.updated_at);
            for field in [
                FieldKey::ProjectId,
                FieldKey::Title,
                FieldKey::ArchivedAt,
                FieldKey::TrashedAt,
                FieldKey::UpdatedMeta,
            ] {
                self.field_clocks
                    .insert((EntityKind::Heading, id, field), stamp);
            }
            self.field_clocks.insert(
                (EntityKind::Heading, id, FieldKey::CreatedMeta),
                FieldStamp::initial(heading.created_at),
            );
            if let Some(trashed_at) = heading.trashed_at {
                self.tombstones.insert(
                    (EntityKind::Heading, id),
                    TombstoneRecord {
                        trashed_at: Some(trashed_at),
                        purged_at: None,
                        tombstone_hlc: HlcTimestamp::from_timestamp(trashed_at, 0, 0),
                    },
                );
            }
        }

        let checklists: Vec<ChecklistItem> =
            self.workspace.checklist_items.values().cloned().collect();
        for item in checklists {
            let id = Uuid::from(item.id);
            let stamp = FieldStamp::initial(item.updated_at);
            for field in [
                FieldKey::Text,
                FieldKey::Completed,
                FieldKey::Deleted,
                FieldKey::UpdatedMeta,
            ] {
                self.field_clocks
                    .insert((EntityKind::ChecklistItem, id, field), stamp);
            }
            self.field_clocks.insert(
                (EntityKind::ChecklistItem, id, FieldKey::CreatedMeta),
                FieldStamp::initial(item.created_at),
            );
        }

        let tags: Vec<Tag> = self.workspace.tags.values().cloned().collect();
        for tag in tags {
            let id = Uuid::from(tag.id);
            let stamp = FieldStamp::initial(tag.updated_at);
            for field in [
                FieldKey::Name,
                FieldKey::ParentId,
                FieldKey::ShortcutSlot,
                FieldKey::UpdatedMeta,
            ] {
                self.field_clocks
                    .insert((EntityKind::Tag, id, field), stamp);
            }
            self.field_clocks.insert(
                (EntityKind::Tag, id, FieldKey::CreatedMeta),
                FieldStamp::initial(tag.created_at),
            );
        }

        let reminders: Vec<Reminder> = self.workspace.reminders.values().cloned().collect();
        for rem in reminders {
            let id = Uuid::from(rem.id);
            let stamp = FieldStamp::initial(rem.updated_at);
            for field in [
                FieldKey::Time,
                FieldKey::Timezone,
                FieldKey::ReminderState,
                FieldKey::UpdatedMeta,
            ] {
                self.field_clocks
                    .insert((EntityKind::Reminder, id, field), stamp);
            }
        }

        let templates: Vec<RepeatTemplate> =
            self.workspace.repeat_templates.values().cloned().collect();
        for tpl in templates {
            let id = Uuid::from(tpl.id);
            let stamp = FieldStamp::initial(tpl.updated_at);
            self.seed_repeat_template_clocks(id, stamp);
        }

        let plans: Vec<UserTaskPlan> = self.workspace.user_task_plans.values().cloned().collect();
        for plan in plans {
            let id = plan_entity_uuid(plan.user_id, plan.task_id);
            let stamp = FieldStamp::initial(plan.updated_at);
            for field in [
                FieldKey::Planning,
                FieldKey::EveningIntent,
                FieldKey::TodayOrder,
                FieldKey::UpdatedMeta,
            ] {
                self.field_clocks
                    .insert((EntityKind::UserTaskPlan, id, field), stamp);
            }
        }

        let orders: Vec<OrderEntry> = self.workspace.order_entries.values().cloned().collect();
        for entry in orders {
            let id = order_entity_uuid(entry.context, entry.item_id);
            let stamp = FieldStamp::initial(entry.updated_at);
            for field in [FieldKey::Position, FieldKey::UpdatedMeta] {
                self.field_clocks
                    .insert((EntityKind::OrderEntry, id, field), stamp);
            }
        }

        let ext_refs: Vec<ExternalRef> = self.workspace.external_refs.values().cloned().collect();
        for ext in ext_refs {
            let id = Uuid::from(ext.id);
            let ts = ext.last_synced_at.unwrap_or_default();
            let stamp = FieldStamp::initial(ts);
            for field in [
                FieldKey::Provider,
                FieldKey::ExternalId,
                FieldKey::ExternalUrl,
                FieldKey::RemoteStatus,
                FieldKey::SyncMode,
                FieldKey::LastSyncedAt,
            ] {
                self.field_clocks
                    .insert((EntityKind::ExternalRef, id, field), stamp);
            }
        }
    }

    fn projected_tag_ids(&self, tag_ids: &[TagId]) -> Vec<TagId> {
        let mut ids = dedup_preserve_order(tag_ids);
        ids.retain(|id| !self.is_purged(EntityKind::Tag, id.as_uuid()));
        ids
    }

    fn normalize_tag_parent(
        tombstones: &BTreeMap<(EntityKind, Uuid), TombstoneRecord>,
        sources: &mut BTreeMap<TagId, Option<TagId>>,
        tag: &mut Tag,
    ) {
        let declared = sources.get(&tag.id).copied().unwrap_or(tag.parent_id);
        let mut parent = declared;
        let mut visited = HashSet::new();
        // Stop at live or unseen parents. Only a tombstone proves a tag is deleted.
        while let Some(id) = parent
            && tombstones
                .get(&(EntityKind::Tag, id.as_uuid()))
                .is_some_and(TombstoneRecord::is_purged)
        {
            if !visited.insert(id) {
                parent = None;
                break;
            }
            parent = sources.get(&id).copied().flatten();
        }
        if parent == Some(tag.id) && parent != declared {
            parent = None;
        }
        if parent == declared {
            sources.remove(&tag.id);
        } else {
            sources.insert(tag.id, declared);
        }
        tag.parent_id = parent;
    }

    fn normalize_tag_parents(&mut self) {
        for tag in self.workspace.tags.values_mut() {
            Self::normalize_tag_parent(&self.tombstones, &mut self.tag_parent_sources, tag);
        }
    }

    /// Restores the tag state of a snapshot. Project the retained deletions as well, so
    /// a metadata-free snapshot from an older server cannot resurrect known tags.
    #[must_use]
    pub fn from_tag_snapshot(workspace: WorkspaceState, metadata: Option<TagSyncMetadata>) -> Self {
        let mut state = Self {
            workspace,
            ..Self::default()
        };
        for tag in state.workspace.tags.values() {
            let id = tag.id.as_uuid();
            let stamp = FieldStamp::initial(tag.updated_at);
            for field in [
                FieldKey::Name,
                FieldKey::ParentId,
                FieldKey::ShortcutSlot,
                FieldKey::UpdatedMeta,
            ] {
                state
                    .field_clocks
                    .insert((EntityKind::Tag, id, field), stamp);
            }
            state.field_clocks.insert(
                (EntityKind::Tag, id, FieldKey::CreatedMeta),
                FieldStamp::initial(tag.created_at),
            );
        }
        if let Some(metadata) = metadata {
            state.tag_parent_sources = metadata.parent_sources;
            for (id, stamp) in metadata.parent_clocks {
                state
                    .field_clocks
                    .insert((EntityKind::Tag, id.as_uuid(), FieldKey::ParentId), stamp);
            }
            for (id, stamp) in metadata.deletion_clocks {
                // Restore tombstones before projecting once, not once per deleted tag.
                state.record_tag_deletion(id, stamp);
            }
            state.project_tag_deletions();
        }
        state
    }

    /// Captures only the tag tombstones and declared-parent merge metadata.
    #[must_use]
    pub fn tag_sync_metadata(&self, owner_id: UserId) -> TagSyncMetadata {
        let mut metadata = TagSyncMetadata {
            owner_id,
            deletion_clocks: BTreeMap::new(),
            parent_clocks: BTreeMap::new(),
            parent_sources: self.tag_parent_sources.clone(),
        };
        for (&(kind, id, field), &stamp) in &self.field_clocks {
            if kind != EntityKind::Tag {
                continue;
            }
            match field {
                FieldKey::Deleted => metadata.deletion_clocks.insert(TagId::from_uuid(id), stamp),
                FieldKey::ParentId => metadata.parent_clocks.insert(TagId::from_uuid(id), stamp),
                _ => continue,
            };
        }
        metadata
    }

    /// Applies a validated tag upsert or delete using the same merge rules as remote sync.
    pub fn merge_tag_mutation(&mut self, action: &DomainAction, stamp: FieldStamp) {
        match action {
            DomainAction::UpsertTag {
                tag_id,
                name,
                parent_id,
                shortcut_slot,
            } => {
                self.upsert_tag(*tag_id, name, *parent_id, *shortcut_slot, stamp);
            }
            DomainAction::DeleteTag { tag_id } => self.delete_tag(*tag_id, stamp),
            _ => {}
        }
    }

    fn delete_tag(&mut self, tag_id: TagId, stamp: FieldStamp) {
        let id = tag_id.as_uuid();
        if !self.lww_wins(EntityKind::Tag, id, FieldKey::Deleted, stamp) {
            return;
        }
        let was_deleted = self.is_purged(EntityKind::Tag, id);
        self.record_tag_deletion(tag_id, stamp);
        if was_deleted {
            return;
        }

        // Projection does not write TagIds, ParentId, or audit clocks on surviving entities.
        for task in self.workspace.tasks.values_mut() {
            task.tag_ids.retain(|id| *id != tag_id);
        }
        for project in self.workspace.projects.values_mut() {
            project.tag_ids.retain(|id| *id != tag_id);
        }
        for area in self.workspace.areas.values_mut() {
            area.tag_ids.retain(|id| *id != tag_id);
        }
        self.normalize_tag_parents();
    }

    fn record_tag_deletion(&mut self, tag_id: TagId, stamp: FieldStamp) {
        let id = tag_id.as_uuid();
        self.field_clocks
            .insert((EntityKind::Tag, id, FieldKey::Deleted), stamp);
        self.tombstones.insert(
            (EntityKind::Tag, id),
            TombstoneRecord {
                trashed_at: None,
                purged_at: Some(stamp.timestamp_ms),
                tombstone_hlc: stamp.hlc(),
            },
        );
        if let Some(tag) = self.workspace.tags.remove(&tag_id) {
            // A previously projected parent must not overwrite its direct assignment.
            self.tag_parent_sources
                .entry(tag_id)
                .or_insert(tag.parent_id);
        }
        self.workspace
            .order_entries
            .remove(&(OrderContext::Tags, id));
        let order_id = order_entity_uuid(OrderContext::Tags, id);
        for field in [FieldKey::Position, FieldKey::UpdatedMeta] {
            self.field_clocks
                .remove(&(EntityKind::OrderEntry, order_id, field));
        }
        for field in [
            FieldKey::Name,
            FieldKey::ShortcutSlot,
            FieldKey::CreatedMeta,
            FieldKey::UpdatedMeta,
        ] {
            self.field_clocks.remove(&(EntityKind::Tag, id, field));
        }
    }

    fn project_tag_deletions(&mut self) {
        if self.tombstones.is_empty() {
            return;
        }
        let tombstones = &self.tombstones;
        let live = |id: &TagId| !tombstones.contains_key(&(EntityKind::Tag, id.as_uuid()));
        for task in self.workspace.tasks.values_mut() {
            task.tag_ids.retain(live);
        }
        for project in self.workspace.projects.values_mut() {
            project.tag_ids.retain(live);
        }
        for area in self.workspace.areas.values_mut() {
            area.tag_ids.retain(live);
        }
        self.normalize_tag_parents();
    }

    fn upsert_tag(
        &mut self,
        tag_id: TagId,
        name: &str,
        parent_id: Option<TagId>,
        shortcut_slot: Option<u8>,
        stamp: FieldStamp,
    ) {
        let id = tag_id.as_uuid();
        if self.is_purged(EntityKind::Tag, id) {
            // A late upsert cannot resurrect the tag, but its winning parent assignment
            // still determines where children of the deleted tag should go.
            if self.lww_wins(EntityKind::Tag, id, FieldKey::ParentId, stamp) {
                self.tag_parent_sources.insert(tag_id, parent_id);
                self.normalize_tag_parents();
            }
            return;
        }
        let mut tag = self
            .workspace
            .tags
            .get(&tag_id)
            .cloned()
            .unwrap_or_else(|| Tag {
                id: tag_id,
                name: name.trim().to_string(),
                parent_id,
                shortcut_slot,
                created_at: stamp.timestamp_ms,
                updated_at: stamp.timestamp_ms,
            });
        if self.lww_wins(EntityKind::Tag, id, FieldKey::Name, stamp) {
            tag.name = name.trim().to_string();
        }
        if self.lww_wins(EntityKind::Tag, id, FieldKey::ParentId, stamp) {
            self.tag_parent_sources.remove(&tag_id);
            tag.parent_id = parent_id;
        }
        if self.lww_wins(EntityKind::Tag, id, FieldKey::ShortcutSlot, stamp) {
            tag.shortcut_slot = shortcut_slot;
        }
        if self.lww_min_wins(EntityKind::Tag, id, FieldKey::CreatedMeta, stamp) {
            tag.created_at = stamp.timestamp_ms;
        }
        if self.lww_wins(EntityKind::Tag, id, FieldKey::UpdatedMeta, stamp) {
            tag.updated_at = stamp.timestamp_ms;
        }
        Self::normalize_tag_parent(&self.tombstones, &mut self.tag_parent_sources, &mut tag);
        self.workspace.tags.insert(tag_id, tag);
    }

    fn seed_task_clocks(&mut self, id: Uuid, stamp: FieldStamp) {
        for field in [
            FieldKey::Title,
            FieldKey::Notes,
            FieldKey::Processing,
            FieldKey::Parent,
            FieldKey::Deadline,
            FieldKey::EffortMinutes,
            FieldKey::Lifecycle,
            FieldKey::LoggedAt,
            FieldKey::TrashedAt,
            FieldKey::AssigneeId,
            FieldKey::SourceUrl,
            FieldKey::TagIds,
            FieldKey::CreatedMeta,
            FieldKey::UpdatedMeta,
        ] {
            self.field_clocks
                .insert((EntityKind::Task, id, field), stamp);
        }
    }

    fn seed_project_clocks(&mut self, id: Uuid, stamp: FieldStamp) {
        for field in [
            FieldKey::Title,
            FieldKey::Notes,
            FieldKey::AreaId,
            FieldKey::Planning,
            FieldKey::Deadline,
            FieldKey::EveningIntent,
            FieldKey::Lifecycle,
            FieldKey::LoggedAt,
            FieldKey::TrashedAt,
            FieldKey::TagIds,
            FieldKey::CreatedMeta,
            FieldKey::UpdatedMeta,
        ] {
            self.field_clocks
                .insert((EntityKind::Project, id, field), stamp);
        }
    }

    fn seed_repeat_template_clocks(&mut self, id: Uuid, stamp: FieldStamp) {
        for field in [
            FieldKey::TargetKind,
            FieldKey::Title,
            FieldKey::Notes,
            FieldKey::Parent,
            FieldKey::Mode,
            FieldKey::Cadence,
            FieldKey::DeadlineOffsetDays,
            FieldKey::ReminderTime,
            FieldKey::EndDate,
            FieldKey::Paused,
            FieldKey::StoppedAt,
            FieldKey::CreatedMeta,
            FieldKey::UpdatedMeta,
        ] {
            self.field_clocks
                .insert((EntityKind::RepeatTemplate, id, field), stamp);
        }
    }

    fn lww_wins(
        &mut self,
        kind: EntityKind,
        entity_id: Uuid,
        field: FieldKey,
        stamp: FieldStamp,
    ) -> bool {
        let key = (kind, entity_id, field);
        match self.field_clocks.get(&key) {
            Some(&existing) if stamp <= existing => false,
            _ => {
                self.field_clocks.insert(key, stamp);
                true
            }
        }
    }

    fn lww_min_wins(
        &mut self,
        kind: EntityKind,
        entity_id: Uuid,
        field: FieldKey,
        stamp: FieldStamp,
    ) -> bool {
        let key = (kind, entity_id, field);
        match self.field_clocks.get(&key) {
            Some(&existing) if stamp >= existing => false,
            _ => {
                self.field_clocks.insert(key, stamp);
                true
            }
        }
    }

    fn current_stamp(
        &self,
        kind: EntityKind,
        entity_id: Uuid,
        field: FieldKey,
    ) -> Option<FieldStamp> {
        self.field_clocks.get(&(kind, entity_id, field)).copied()
    }

    fn check_not_purged(&self, kind: EntityKind, entity_id: Uuid) -> Result<(), ApiError> {
        if self.is_purged(kind, entity_id) {
            let (message, details) = match kind {
                EntityKind::Task => (
                    "cannot mutate permanently purged task".to_string(),
                    json!({ "task_id": entity_id.to_string() }),
                ),
                EntityKind::Project => (
                    "cannot mutate permanently purged project".to_string(),
                    json!({ "project_id": entity_id.to_string() }),
                ),
                EntityKind::Heading => (
                    "cannot mutate permanently purged heading".to_string(),
                    json!({ "heading_id": entity_id.to_string() }),
                ),
                other => (
                    format!("cannot mutate permanently purged {}", other.as_str()),
                    json!({ "entity_id": entity_id.to_string() }),
                ),
            };
            return Err(ApiError::with_details(
                "tombstone_conflict",
                message,
                details,
            ));
        }
        Ok(())
    }

    fn effective_area_role(
        &self,
        area_id: AreaId,
        user_id: UserId,
    ) -> Option<Result<ShareRole, ApiError>> {
        let scope = ShareScope::Area(area_id);
        let has_any_grant = self.workspace.share_grants.keys().any(|(s, _)| *s == scope);
        if !has_any_grant {
            return None;
        }
        match self.workspace.share_grants.get(&(scope, user_id)) {
            Some(grant) => Some(Ok(grant.role)),
            None => Some(Err(ApiError::new(
                "permission_denied",
                "actor does not have access to shared area",
            ))),
        }
    }

    fn effective_project_role(
        &self,
        project_id: ProjectId,
        user_id: UserId,
    ) -> Option<Result<ShareRole, ApiError>> {
        let project_scope = ShareScope::Project(project_id);
        let area_scope = self
            .workspace
            .projects
            .get(&project_id)
            .and_then(|p| p.area_id)
            .map(ShareScope::Area);

        let has_any_grant = self
            .workspace
            .share_grants
            .keys()
            .any(|(s, _)| *s == project_scope || area_scope.is_some_and(|ascp| *s == ascp));
        if !has_any_grant {
            return None;
        }

        let mut best: Option<ShareRole> = None;
        if let Some(grant) = self.workspace.share_grants.get(&(project_scope, user_id)) {
            best = Some(max_role(best, grant.role));
        }
        if let Some(ascp) = area_scope
            && let Some(grant) = self.workspace.share_grants.get(&(ascp, user_id))
        {
            best = Some(max_role(best, grant.role));
        }

        match best {
            Some(role) => Some(Ok(role)),
            None => Some(Err(ApiError::new(
                "permission_denied",
                "actor does not have access to shared project",
            ))),
        }
    }

    fn effective_parent_role(
        &self,
        parent: Option<TaskParent>,
        user_id: UserId,
    ) -> Option<Result<ShareRole, ApiError>> {
        match parent {
            Some(TaskParent::Project { project_id, .. }) => {
                self.effective_project_role(project_id, user_id)
            }
            Some(TaskParent::Area(area_id)) => self.effective_area_role(area_id, user_id),
            None => None,
        }
    }

    fn check_parent_read_access(
        &self,
        parent: Option<TaskParent>,
        user_id: UserId,
    ) -> Result<(), ApiError> {
        match self.effective_parent_role(parent, user_id) {
            None | Some(Ok(_)) => Ok(()),
            Some(Err(err)) => Err(err),
        }
    }

    fn check_parent_write_access(
        &self,
        parent: Option<TaskParent>,
        user_id: UserId,
        viewer_message: &str,
    ) -> Result<(), ApiError> {
        match self.effective_parent_role(parent, user_id) {
            None | Some(Ok(ShareRole::Owner | ShareRole::Editor)) => Ok(()),
            Some(Ok(ShareRole::Viewer)) => Err(ApiError::new("permission_denied", viewer_message)),
            Some(Err(err)) => Err(err),
        }
    }

    fn check_project_write_access(
        &self,
        project_id: ProjectId,
        user_id: UserId,
    ) -> Result<(), ApiError> {
        match self.effective_project_role(project_id, user_id) {
            None | Some(Ok(ShareRole::Owner | ShareRole::Editor)) => Ok(()),
            Some(Ok(ShareRole::Viewer)) => Err(ApiError::new(
                "permission_denied",
                "viewer role cannot mutate shared project",
            )),
            Some(Err(err)) => Err(err),
        }
    }

    fn check_area_write_access(&self, area_id: AreaId, user_id: UserId) -> Result<(), ApiError> {
        match self.effective_area_role(area_id, user_id) {
            None | Some(Ok(ShareRole::Owner | ShareRole::Editor)) => Ok(()),
            Some(Ok(ShareRole::Viewer)) => Err(ApiError::new(
                "permission_denied",
                "viewer role cannot mutate shared area",
            )),
            Some(Err(err)) => Err(err),
        }
    }

    fn check_order_context_access(
        &self,
        context: OrderContext,
        item_id: Uuid,
        actor_user_id: UserId,
    ) -> Result<(), ApiError> {
        match context {
            OrderContext::PersonalToday(uid) => {
                if uid != actor_user_id {
                    return Err(ApiError::new(
                        "permission_denied",
                        "cannot modify another user's personal Today order",
                    ));
                }
                self.check_not_purged(EntityKind::Task, item_id)?;
                let task_id = TaskId::from_uuid(item_id);
                if let Some(task) = self.workspace.tasks.get(&task_id) {
                    self.check_parent_read_access(task.parent, actor_user_id)?;
                }
                Ok(())
            }
            OrderContext::Project(pid) => {
                self.check_not_purged(EntityKind::Project, Uuid::from(pid))?;
                self.check_not_purged(EntityKind::Task, item_id)?;
                self.check_not_purged(EntityKind::Heading, item_id)?;
                self.check_project_write_access(pid, actor_user_id)
            }
            OrderContext::Heading(hid) => {
                self.check_not_purged(EntityKind::Heading, Uuid::from(hid))?;
                let heading = self
                    .workspace
                    .headings
                    .get(&hid)
                    .ok_or_else(|| not_found_err("heading", hid))?;
                self.check_not_purged(EntityKind::Project, Uuid::from(heading.project_id))?;
                self.check_not_purged(EntityKind::Task, item_id)?;
                self.check_project_write_access(heading.project_id, actor_user_id)?;
                Ok(())
            }
            OrderContext::Area(aid) => {
                self.check_not_purged(EntityKind::Task, item_id)?;
                self.check_not_purged(EntityKind::Project, item_id)?;
                self.check_area_write_access(aid, actor_user_id)
            }
            OrderContext::Checklist(tid) => {
                self.check_not_purged(EntityKind::Task, Uuid::from(tid))?;
                self.check_not_purged(EntityKind::ChecklistItem, item_id)?;
                if let Some(task) = self.workspace.tasks.get(&tid) {
                    self.check_parent_write_access(
                        task.parent,
                        actor_user_id,
                        "viewer role cannot reorder shared checklist items",
                    )?;
                }
                Ok(())
            }
            OrderContext::Inbox => {
                self.check_not_purged(EntityKind::Task, item_id)?;
                Ok(())
            }
            OrderContext::Tags => {
                self.check_not_purged(EntityKind::Tag, item_id)?;
                Ok(())
            }
        }
    }

    fn validate_parent_exists(&self, parent: Option<TaskParent>) -> Result<(), ApiError> {
        match parent {
            None => Ok(()),
            Some(TaskParent::Area(area_id)) => {
                if !self.workspace.areas.contains_key(&area_id) {
                    return Err(not_found_err("area", area_id));
                }
                Ok(())
            }
            Some(TaskParent::Project {
                project_id,
                heading_id,
            }) => {
                self.check_not_purged(EntityKind::Project, Uuid::from(project_id))?;
                if !self.workspace.projects.contains_key(&project_id) {
                    return Err(not_found_err("project", project_id));
                }
                if let Some(hid) = heading_id {
                    self.check_not_purged(EntityKind::Heading, Uuid::from(hid))?;
                    let Some(heading) = self.workspace.headings.get(&hid) else {
                        return Err(not_found_err("heading", hid));
                    };
                    if heading.project_id != project_id {
                        return Err(ApiError::new(
                            "invalid_transition",
                            format!(
                                "heading {hid} belongs to project {}, not {project_id}",
                                heading.project_id
                            ),
                        ));
                    }
                }
                Ok(())
            }
        }
    }

    fn apply_task_updated_meta(&mut self, task: &mut Task, stamp: FieldStamp, actor: UserId) {
        self.record_task_direct_updated_meta(task.id, stamp, actor);
        if self.lww_wins(
            EntityKind::Task,
            Uuid::from(task.id),
            FieldKey::UpdatedMeta,
            stamp,
        ) {
            task.updated_at = stamp.timestamp_ms;
            task.updated_by = actor;
        }
    }

    fn apply_project_updated_meta(
        &mut self,
        project: &mut Project,
        stamp: FieldStamp,
        actor: UserId,
    ) {
        if self.lww_wins(
            EntityKind::Project,
            Uuid::from(project.id),
            FieldKey::UpdatedMeta,
            stamp,
        ) {
            project.updated_at = stamp.timestamp_ms;
            project.updated_by = actor;
        }
    }

    fn apply_order_entry_lww(
        &mut self,
        context: OrderContext,
        item_id: Uuid,
        position: Option<crate::model::OrderKey>,
        stamp: FieldStamp,
    ) {
        let oid = order_entity_uuid(context, item_id);
        if self.lww_wins(EntityKind::OrderEntry, oid, FieldKey::Position, stamp) {
            match position {
                Some(pos) => {
                    let updated_at =
                        if self.lww_wins(EntityKind::OrderEntry, oid, FieldKey::UpdatedMeta, stamp)
                        {
                            stamp.timestamp_ms
                        } else {
                            self.workspace
                                .order_entries
                                .get(&(context, item_id))
                                .map_or(stamp.timestamp_ms, |e| e.updated_at)
                        };
                    self.workspace.order_entries.insert(
                        (context, item_id),
                        OrderEntry {
                            context,
                            item_id,
                            position: pos,
                            updated_at,
                        },
                    );
                }
                None => {
                    self.workspace.order_entries.remove(&(context, item_id));
                    let _ =
                        self.lww_wins(EntityKind::OrderEntry, oid, FieldKey::UpdatedMeta, stamp);
                }
            }
        }
    }

    fn purge_task_cascade(&mut self, task_id: TaskId) {
        self.workspace.tasks.remove(&task_id);
        self.workspace
            .user_task_plans
            .retain(|&(_, tid), _| tid != task_id);
        self.workspace
            .checklist_items
            .retain(|_, item| item.task_id != task_id);
        self.workspace
            .reminders
            .retain(|_, rem| rem.task_id != task_id);
        self.workspace
            .external_refs
            .retain(|_, ext| ext.task_id != task_id);
        let task_uuid = Uuid::from(task_id);
        self.workspace.order_entries.retain(|&(ctx, item_id), _| {
            item_id != task_uuid && ctx != OrderContext::Checklist(task_id)
        });
        for links in self.workspace.project_trash_links.values_mut() {
            links.retain(|&id| id != task_id);
        }
        self.workspace
            .project_trash_links
            .retain(|_, ids| !ids.is_empty());
        for links in self.workspace.heading_trash_links.values_mut() {
            links.retain(|&id| id != task_id);
        }
        self.workspace
            .heading_trash_links
            .retain(|_, ids| !ids.is_empty());
        self.heading_trash_journal.tasks.remove(&task_id);
    }

    fn ensure_task_cascade_baseline(&mut self, task_id: TaskId) {
        if self.heading_trash_journal.tasks.contains_key(&task_id) {
            return;
        }
        let Some(task) = self.workspace.tasks.get(&task_id) else {
            return;
        };
        let tu = Uuid::from(task_id);
        let linked_heading = self
            .workspace
            .heading_trash_links
            .iter()
            .find_map(|(&hid, ids)| ids.contains(&task_id).then_some(hid));
        let updated_meta = self
            .current_stamp(EntityKind::Task, tu, FieldKey::UpdatedMeta)
            .map(|s| (s, task.updated_by));
        self.heading_trash_journal.tasks.insert(
            task_id,
            TaskCascadeHistory {
                initial: Some(TaskInitialCascadeState {
                    parent: task.parent,
                    parent_stamp: self.current_stamp(EntityKind::Task, tu, FieldKey::Parent),
                    is_open: task.lifecycle.is_open(),
                    lifecycle_stamp: self.current_stamp(EntityKind::Task, tu, FieldKey::Lifecycle),
                    is_logged: task.is_logged(),
                    logged_stamp: self.current_stamp(EntityKind::Task, tu, FieldKey::LoggedAt),
                    trashed_at: task.trashed_at,
                    trashed_stamp: self.current_stamp(EntityKind::Task, tu, FieldKey::TrashedAt),
                    linked_heading,
                }),
                parent_writes: BTreeMap::new(),
                lifecycle_open_writes: BTreeMap::new(),
                logged_writes: BTreeMap::new(),
                trashed_writes: BTreeMap::new(),
                direct_updated_meta: updated_meta,
            },
        );
    }

    fn record_task_created(
        &mut self,
        task_id: TaskId,
        stamp: FieldStamp,
        actor: UserId,
        parent: Option<TaskParent>,
    ) {
        let mut hist = TaskCascadeHistory::default();
        hist.parent_writes.insert(stamp, parent);
        hist.lifecycle_open_writes.insert(stamp, true);
        hist.logged_writes.insert(stamp, false);
        hist.trashed_writes
            .insert(stamp, TaskTrashedDirectOp::Initial);
        hist.direct_updated_meta = Some((stamp, actor));
        self.heading_trash_journal.tasks.insert(task_id, hist);
    }

    fn record_task_direct_updated_meta(
        &mut self,
        task_id: TaskId,
        stamp: FieldStamp,
        actor: UserId,
    ) {
        self.ensure_task_cascade_baseline(task_id);
        let hist = self.heading_trash_journal.tasks.entry(task_id).or_default();
        if hist.direct_updated_meta.is_none_or(|(s, _)| stamp > s) {
            hist.direct_updated_meta = Some((stamp, actor));
        }
    }

    fn record_task_parent_write(
        &mut self,
        task_id: TaskId,
        stamp: FieldStamp,
        parent: Option<TaskParent>,
    ) {
        self.ensure_task_cascade_baseline(task_id);
        self.heading_trash_journal
            .tasks
            .entry(task_id)
            .or_default()
            .parent_writes
            .insert(stamp, parent);
    }

    fn record_task_lifecycle_write(&mut self, task_id: TaskId, stamp: FieldStamp, is_open: bool) {
        self.ensure_task_cascade_baseline(task_id);
        self.heading_trash_journal
            .tasks
            .entry(task_id)
            .or_default()
            .lifecycle_open_writes
            .insert(stamp, is_open);
    }

    fn record_task_logged_write(&mut self, task_id: TaskId, stamp: FieldStamp, is_logged: bool) {
        self.ensure_task_cascade_baseline(task_id);
        self.heading_trash_journal
            .tasks
            .entry(task_id)
            .or_default()
            .logged_writes
            .insert(stamp, is_logged);
    }

    fn record_task_trashed_write(
        &mut self,
        task_id: TaskId,
        stamp: FieldStamp,
        op: TaskTrashedDirectOp,
    ) {
        self.ensure_task_cascade_baseline(task_id);
        self.heading_trash_journal
            .tasks
            .entry(task_id)
            .or_default()
            .trashed_writes
            .insert(stamp, op);
    }

    fn record_heading_trash_op(
        &mut self,
        heading_id: HeadingId,
        stamp: FieldStamp,
        op: HeadingTrashOp,
    ) {
        self.heading_trash_journal
            .heading_ops
            .entry(heading_id)
            .or_default()
            .insert(stamp, op);
    }

    fn reconcile_heading_cascades(&mut self, heading_id: HeadingId) {
        let mut candidate_ids: BTreeSet<TaskId> = BTreeSet::new();
        for (&tid, task) in &self.workspace.tasks {
            if matches!(
                task.parent,
                Some(TaskParent::Project {
                    heading_id: Some(h),
                    ..
                }) if h == heading_id
            ) {
                candidate_ids.insert(tid);
            }
        }
        if let Some(linked) = self.workspace.heading_trash_links.get(&heading_id) {
            candidate_ids.extend(linked.iter().copied());
        }
        for (&tid, hist) in &self.heading_trash_journal.tasks {
            if self.workspace.tasks.contains_key(&tid) && hist.touches_heading(heading_id) {
                candidate_ids.insert(tid);
            }
        }
        for tid in candidate_ids {
            self.reconcile_task_heading_cascades(tid);
        }
    }

    fn reconcile_task_heading_cascades(&mut self, task_id: TaskId) {
        if !self.workspace.tasks.contains_key(&task_id) {
            return;
        }
        self.ensure_task_cascade_baseline(task_id);
        let Some(hist) = self.heading_trash_journal.tasks.get(&task_id).cloned() else {
            return;
        };

        let mut touched_headings: BTreeSet<HeadingId> = BTreeSet::new();
        if let Some(init) = &hist.initial {
            if let Some(TaskParent::Project {
                heading_id: Some(h),
                ..
            }) = init.parent
            {
                touched_headings.insert(h);
            }
            if let Some(h) = init.linked_heading {
                touched_headings.insert(h);
            }
        }
        for parent in hist.parent_writes.values() {
            if let Some(TaskParent::Project {
                heading_id: Some(h),
                ..
            }) = parent
            {
                touched_headings.insert(*h);
            }
        }

        let has_relevant_heading_ops = touched_headings
            .iter()
            .any(|h| self.heading_trash_journal.heading_ops.contains_key(h));
        let has_initial_link = hist
            .initial
            .as_ref()
            .is_some_and(|i| i.linked_heading.is_some());
        let has_existing_link = self
            .workspace
            .heading_trash_links
            .values()
            .any(|ids| ids.contains(&task_id));
        if !has_relevant_heading_ops && !has_initial_link && !has_existing_link {
            return;
        }

        enum ReplayStep {
            DirectTask {
                parent: Option<Option<TaskParent>>,
                is_open: Option<bool>,
                is_logged: Option<bool>,
                trashed: Option<TaskTrashedDirectOp>,
            },
            HeadingOp {
                heading_id: HeadingId,
                op: HeadingTrashOp,
            },
        }

        let mut timeline: BTreeMap<FieldStamp, ReplayStep> = BTreeMap::new();
        for (&stamp, &parent) in &hist.parent_writes {
            timeline
                .entry(stamp)
                .and_modify(|step| {
                    if let ReplayStep::DirectTask { parent: p, .. } = step {
                        *p = Some(parent);
                    }
                })
                .or_insert(ReplayStep::DirectTask {
                    parent: Some(parent),
                    is_open: None,
                    is_logged: None,
                    trashed: None,
                });
        }
        for (&stamp, &is_open) in &hist.lifecycle_open_writes {
            timeline
                .entry(stamp)
                .and_modify(|step| {
                    if let ReplayStep::DirectTask { is_open: o, .. } = step {
                        *o = Some(is_open);
                    }
                })
                .or_insert(ReplayStep::DirectTask {
                    parent: None,
                    is_open: Some(is_open),
                    is_logged: None,
                    trashed: None,
                });
        }
        for (&stamp, &is_logged) in &hist.logged_writes {
            timeline
                .entry(stamp)
                .and_modify(|step| {
                    if let ReplayStep::DirectTask { is_logged: l, .. } = step {
                        *l = Some(is_logged);
                    }
                })
                .or_insert(ReplayStep::DirectTask {
                    parent: None,
                    is_open: None,
                    is_logged: Some(is_logged),
                    trashed: None,
                });
        }
        for (&stamp, &trashed) in &hist.trashed_writes {
            timeline
                .entry(stamp)
                .and_modify(|step| {
                    if let ReplayStep::DirectTask { trashed: t, .. } = step {
                        *t = Some(trashed);
                    }
                })
                .or_insert(ReplayStep::DirectTask {
                    parent: None,
                    is_open: None,
                    is_logged: None,
                    trashed: Some(trashed),
                });
        }
        for hid in &touched_headings {
            if let Some(ops) = self.heading_trash_journal.heading_ops.get(hid) {
                for (&stamp, &op) in ops {
                    timeline.insert(
                        stamp,
                        ReplayStep::HeadingOp {
                            heading_id: *hid,
                            op,
                        },
                    );
                }
            }
        }

        let (
            mut cur_parent,
            mut parent_stamp,
            mut cur_open,
            mut cur_logged,
            mut cur_trashed,
            mut trashed_stamp,
            mut linked_heading,
            init_parent_stamp,
            init_lifecycle_stamp,
            init_logged_stamp,
            init_trashed_stamp,
        ) = if let Some(init) = &hist.initial {
            (
                init.parent,
                init.parent_stamp,
                init.is_open,
                init.is_logged,
                init.trashed_at,
                init.trashed_stamp,
                init.linked_heading,
                init.parent_stamp,
                init.lifecycle_stamp,
                init.logged_stamp,
                init.trashed_stamp,
            )
        } else {
            (
                None, None, true, false, None, None, None, None, None, None, None,
            )
        };
        let mut cascade_updated_meta: Option<(FieldStamp, UserId)> = None;

        for (step_stamp, step) in timeline {
            match step {
                ReplayStep::DirectTask {
                    parent,
                    is_open,
                    is_logged,
                    trashed,
                } => {
                    if let Some(p) = parent
                        && init_parent_stamp.is_none_or(|s| step_stamp > s)
                    {
                        cur_parent = p;
                        parent_stamp = Some(step_stamp);
                    }
                    if let Some(open) = is_open
                        && init_lifecycle_stamp.is_none_or(|s| step_stamp > s)
                    {
                        cur_open = open;
                    }
                    if let Some(logged) = is_logged
                        && init_logged_stamp.is_none_or(|s| step_stamp > s)
                    {
                        cur_logged = logged;
                    }
                    if let Some(trash_op) = trashed
                        && init_trashed_stamp.is_none_or(|s| step_stamp > s)
                    {
                        match trash_op {
                            TaskTrashedDirectOp::Initial => {
                                if trashed_stamp.is_none() {
                                    cur_trashed = None;
                                    trashed_stamp = Some(step_stamp);
                                }
                            }
                            TaskTrashedDirectOp::Trash(ts) => {
                                if cur_trashed.is_none() {
                                    cur_trashed = Some(ts);
                                    linked_heading = None;
                                }
                                trashed_stamp = Some(step_stamp);
                            }
                            TaskTrashedDirectOp::Restore => {
                                cur_trashed = None;
                                trashed_stamp = Some(step_stamp);
                                linked_heading = None;
                            }
                        }
                    }
                }
                ReplayStep::HeadingOp { heading_id, op } => match op {
                    HeadingTrashOp::Trash {
                        project_id,
                        trash_open_tasks,
                        actor,
                    } => {
                        let under_h = matches!(
                            cur_parent,
                            Some(TaskParent::Project {
                                heading_id: Some(h),
                                ..
                            }) if h == heading_id
                        );
                        let eligible = under_h && cur_trashed.is_none() && !cur_logged && cur_open;
                        if eligible {
                            if trash_open_tasks {
                                if init_trashed_stamp.is_none_or(|s| step_stamp > s) {
                                    cur_trashed = Some(step_stamp.timestamp_ms);
                                    trashed_stamp = Some(step_stamp);
                                    linked_heading = Some(heading_id);
                                    cascade_updated_meta = Some((step_stamp, actor));
                                }
                            } else if init_parent_stamp.is_none_or(|s| step_stamp > s) {
                                cur_parent = Some(TaskParent::Project {
                                    project_id,
                                    heading_id: None,
                                });
                                parent_stamp = Some(step_stamp);
                                cascade_updated_meta = Some((step_stamp, actor));
                            }
                        }
                    }
                    HeadingTrashOp::Restore { actor } => {
                        if linked_heading == Some(heading_id)
                            && init_trashed_stamp.is_none_or(|s| step_stamp > s)
                        {
                            linked_heading = None;
                            let under_h = matches!(
                                cur_parent,
                                Some(TaskParent::Project {
                                    heading_id: Some(h),
                                    ..
                                }) if h == heading_id
                            );
                            if cur_trashed.is_some() && under_h {
                                cur_trashed = None;
                                trashed_stamp = Some(step_stamp);
                                cascade_updated_meta = Some((step_stamp, actor));
                            }
                        }
                    }
                    HeadingTrashOp::Purged => {
                        if linked_heading == Some(heading_id) {
                            linked_heading = None;
                        }
                    }
                },
            }
        }

        let tu = Uuid::from(task_id);
        let is_purged = self.is_purged(EntityKind::Task, tu);
        if let Some(task) = self.workspace.tasks.get_mut(&task_id) {
            task.parent = cur_parent;
            if let Some(ps) = parent_stamp {
                self.field_clocks
                    .insert((EntityKind::Task, tu, FieldKey::Parent), ps);
            }
            task.trashed_at = cur_trashed;
            if let Some(ts) = trashed_stamp {
                self.field_clocks
                    .insert((EntityKind::Task, tu, FieldKey::TrashedAt), ts);
            }
            let effective_updated_meta = match (hist.direct_updated_meta, cascade_updated_meta) {
                (Some(d), Some(c)) => Some(if c.0 > d.0 { c } else { d }),
                (Some(d), None) => Some(d),
                (None, Some(c)) => Some(c),
                (None, None) => None,
            };
            if let Some((um_stamp, um_actor)) = effective_updated_meta {
                task.updated_at = um_stamp.timestamp_ms;
                task.updated_by = um_actor;
                self.field_clocks
                    .insert((EntityKind::Task, tu, FieldKey::UpdatedMeta), um_stamp);
            }
        }
        if !is_purged {
            if let Some(trashed_at) = cur_trashed {
                let hlc = trashed_stamp
                    .map(FieldStamp::hlc)
                    .unwrap_or_else(|| HlcTimestamp::from_timestamp(trashed_at, 0, 0));
                self.tombstones.insert(
                    (EntityKind::Task, tu),
                    TombstoneRecord {
                        trashed_at: Some(trashed_at),
                        purged_at: None,
                        tombstone_hlc: hlc,
                    },
                );
            } else {
                self.tombstones.remove(&(EntityKind::Task, tu));
            }
        }

        for links in self.workspace.heading_trash_links.values_mut() {
            links.retain(|&id| id != task_id);
        }
        if let Some(hid) = linked_heading {
            let entry = self.workspace.heading_trash_links.entry(hid).or_default();
            if let Err(idx) = entry.binary_search(&task_id) {
                entry.insert(idx, task_id);
            }
        }
        self.workspace
            .heading_trash_links
            .retain(|_, ids| !ids.is_empty());
    }
}

/// Deterministic comparator for [`OrderEntry`] sorting by `(position, item_id)`.
#[must_use]
pub fn compare_order_entries(a: &OrderEntry, b: &OrderEntry) -> Ordering {
    (&a.position, a.item_id).cmp(&(&b.position, b.item_id))
}

/// Applies a batch of remote [`OpEnvelope`] operations idempotently to `sync_state`.
///
/// - Duplicate `op_id`s return [`PushOpStatus::Duplicate`] with their original `server_seq`
///   and perform zero state mutations.
/// - Unauthorized, invalid, or tombstone-conflicting operations return
///   [`PushOpStatus::Rejected`] with `server_seq == 0` and leave state unchanged.
/// - Accepted operations advance `sync_state.server_cursor` by 1 and merge deterministically
///   at the field level (with commutative 3-way Markdown note merging for `notes`).
#[must_use]
pub fn apply_remote_ops(
    sync_state: &mut SyncState,
    ops: &[OpEnvelope],
    ctx: SyncApplyContext,
) -> Vec<OpApplyResult> {
    ops.iter()
        .map(|envelope| apply_remote_op(sync_state, envelope, ctx))
        .collect()
}

/// Applies a single remote [`OpEnvelope`] idempotently to `sync_state`.
#[must_use]
pub fn apply_remote_op(
    sync_state: &mut SyncState,
    envelope: &OpEnvelope,
    ctx: SyncApplyContext,
) -> OpApplyResult {
    // 1. Strict idempotency: already-applied op_id is a no-op echoing original server_seq.
    if let Some(&existing_seq) = sync_state.applied_ops.get(&envelope.op_id) {
        return OpApplyResult {
            op_id: envelope.op_id,
            server_seq: existing_seq,
            status: PushOpStatus::Duplicate,
            error: None,
            note_had_conflict: false,
        };
    }

    // 2. Protocol version guard.
    if envelope.protocol_version != PROTOCOL_VERSION {
        return rejected(
            envelope.op_id,
            ApiError::new(
                "invalid_protocol_version",
                format!(
                    "unsupported protocol_version {}, expected {PROTOCOL_VERSION}",
                    envelope.protocol_version
                ),
            ),
        );
    }

    let meta = ActionMetadata {
        op_id: envelope.op_id,
        actor_id: envelope.actor_id,
        actor_type: envelope.actor_type,
        timestamp_ms: envelope.timestamp_ms,
    };
    let stamp = FieldStamp::from_envelope(envelope);

    // 3. Read-only HLC drift and logical-overflow pre-flight check when `now_ms` is provided.
    if let Some(now_ms) = ctx.now_ms
        && let Err(err) = sync_state.hlc.preview_receive(stamp.hlc(), now_ms)
    {
        let code = match err {
            HlcError::ClockDriftExceeded { .. } => "clock_drift_exceeded",
            HlcError::LogicalOverflow { .. } => "hlc_logical_overflow",
        };
        return rejected(envelope.op_id, ApiError::new(code, err.to_string()));
    }

    // 4. Policy guard: forbid_hard_delete blocks PurgeTrashed before any mutation.
    if ctx.forbid_hard_delete && matches!(envelope.action, DomainAction::PurgeTrashed { .. }) {
        return rejected(
            envelope.op_id,
            ApiError::new(
                "permission_denied",
                "permanent purge is forbidden by workspace hard-delete policy",
            ),
        );
    }

    // 5. Action-level invariant and capability validation (matches action.rs error messages).
    if let Err(err) = envelope.action.validate(&meta, ctx.capabilities) {
        return rejected(envelope.op_id, domain_error_to_api_error(err));
    }

    // 6. Execute field-level merge atomically (all checks happen before state mutation).
    match apply_action_field_merge(sync_state, &meta, stamp, &envelope.action, ctx) {
        Ok(note_had_conflict) => {
            if let Some(now_ms) = ctx.now_ms {
                let _ = sync_state.hlc.receive(stamp.hlc(), now_ms);
            } else {
                sync_state.hlc.observe_deterministic(stamp.hlc());
            }
            sync_state.server_cursor += 1;
            let seq = sync_state.server_cursor;
            sync_state.applied_ops.insert(envelope.op_id, seq);
            OpApplyResult {
                op_id: envelope.op_id,
                server_seq: seq,
                status: PushOpStatus::Applied,
                error: None,
                note_had_conflict,
            }
        }
        Err(api_err) => rejected(envelope.op_id, api_err),
    }
}

fn apply_action_field_merge(
    state: &mut SyncState,
    meta: &ActionMetadata,
    stamp: FieldStamp,
    action: &DomainAction,
    ctx: SyncApplyContext,
) -> Result<bool, ApiError> {
    let actor = UserId::from_uuid(meta.actor_id.as_uuid());

    match action {
        DomainAction::CreateTask {
            task_id,
            title,
            notes,
            processing,
            parent,
            deadline,
            effort_minutes,
            assignee_id,
            source_url,
            tag_ids,
        } => {
            let tid = Uuid::from(*task_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let trimmed = title.trim();
            if trimmed.is_empty() {
                return Err(ApiError::new(
                    "invalid_input",
                    "task title must not be empty",
                ));
            }
            state.validate_parent_exists(*parent)?;
            state.check_parent_write_access(
                *parent,
                actor,
                "viewer role cannot create tasks in shared container",
            )?;

            if let Some(mut existing) = state.workspace.tasks.get(task_id).cloned() {
                state.check_parent_write_access(
                    existing.parent,
                    actor,
                    "viewer role cannot mutate existing shared task",
                )?;
                state.ensure_task_cascade_baseline(*task_id);
                // Concurrent creation with identical UUID: merge fields deterministically.
                if state.lww_wins(EntityKind::Task, tid, FieldKey::Title, stamp) {
                    existing.title = trimmed.to_string();
                }
                if state.lww_wins(EntityKind::Task, tid, FieldKey::Processing, stamp) {
                    existing.processing = *processing;
                }
                if state.lww_wins(EntityKind::Task, tid, FieldKey::Parent, stamp) {
                    existing.parent = *parent;
                }
                if state.lww_wins(EntityKind::Task, tid, FieldKey::Deadline, stamp) {
                    existing.deadline = *deadline;
                }
                if state.lww_wins(EntityKind::Task, tid, FieldKey::EffortMinutes, stamp) {
                    existing.effort_minutes = *effort_minutes;
                }
                if state.lww_wins(EntityKind::Task, tid, FieldKey::AssigneeId, stamp) {
                    existing.assignee_id = *assignee_id;
                }
                if state.lww_wins(EntityKind::Task, tid, FieldKey::SourceUrl, stamp) {
                    existing.source_url = source_url.clone();
                }
                if state.lww_wins(EntityKind::Task, tid, FieldKey::TagIds, stamp) {
                    existing.tag_ids = state.projected_tag_ids(tag_ids);
                }
                let initial_create_stamp = state
                    .current_stamp(EntityKind::Task, tid, FieldKey::CreatedMeta)
                    .unwrap_or_else(|| FieldStamp::initial(existing.created_at));
                let merge_res = state
                    .note_states
                    .entry((EntityKind::Task, tid))
                    .or_insert_with(|| NoteMergeState::new(existing.notes.clone()))
                    .record_concurrent_create(initial_create_stamp, stamp, notes.clone());
                existing.notes = merge_res.merged;
                let _ = state.lww_wins(EntityKind::Task, tid, FieldKey::Notes, stamp);
                if state.lww_min_wins(EntityKind::Task, tid, FieldKey::CreatedMeta, stamp) {
                    existing.created_at = meta.timestamp_ms;
                    existing.created_by = actor;
                }
                state.apply_task_updated_meta(&mut existing, stamp, actor);
                state.workspace.tasks.insert(*task_id, existing);
                state.record_task_parent_write(*task_id, stamp, *parent);
                state.reconcile_task_heading_cascades(*task_id);
                return Ok(merge_res.had_conflict);
            }

            let task = Task {
                id: *task_id,
                title: trimmed.to_string(),
                notes: notes.clone(),
                processing: *processing,
                parent: *parent,
                deadline: *deadline,
                effort_minutes: *effort_minutes,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                assignee_id: *assignee_id,
                created_by: actor,
                updated_by: actor,
                completed_by: None,
                repeat_occurrence: None,
                source_url: source_url.clone(),
                tag_ids: state.projected_tag_ids(tag_ids),
                created_at: meta.timestamp_ms,
                updated_at: meta.timestamp_ms,
            };
            state.workspace.tasks.insert(*task_id, task);
            state.seed_task_clocks(tid, stamp);
            state
                .note_states
                .insert((EntityKind::Task, tid), NoteMergeState::new(notes.clone()));
            state.record_task_created(*task_id, stamp, actor, *parent);
            state.reconcile_task_heading_cascades(*task_id);
            Ok(false)
        }

        DomainAction::UpdateTaskContent {
            task_id,
            title,
            notes,
            assignee_id,
            source_url,
        } => {
            let tid = Uuid::from(*task_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let mut task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;

            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot mutate shared project task content",
            )?;

            if let Some(new_title) = title {
                let trimmed = new_title.trim();
                if trimmed.is_empty() {
                    return Err(ApiError::new(
                        "invalid_input",
                        "task title must not be empty",
                    ));
                }
                if state.lww_wins(EntityKind::Task, tid, FieldKey::Title, stamp) {
                    task.title = trimmed.to_string();
                }
            }

            let mut note_conflict = false;
            if let Some(new_notes) = notes {
                let merge_res = state
                    .note_states
                    .entry((EntityKind::Task, tid))
                    .or_insert_with(|| NoteMergeState::new(task.notes.clone()))
                    .record_edit(stamp, new_notes.clone());
                task.notes = merge_res.merged;
                note_conflict = merge_res.had_conflict;
                let _ = state.lww_wins(EntityKind::Task, tid, FieldKey::Notes, stamp);
            }

            if !matches!(assignee_id, FieldPatch::Unchanged)
                && state.lww_wins(EntityKind::Task, tid, FieldKey::AssigneeId, stamp)
            {
                apply_field_patch(&mut task.assignee_id, assignee_id.clone());
            }

            if !matches!(source_url, FieldPatch::Unchanged)
                && state.lww_wins(EntityKind::Task, tid, FieldKey::SourceUrl, stamp)
            {
                apply_field_patch(&mut task.source_url, source_url.clone());
            }

            state.apply_task_updated_meta(&mut task, stamp, actor);
            state.workspace.tasks.insert(*task_id, task);
            Ok(note_conflict)
        }

        DomainAction::AssignPersonalPlan {
            user_id,
            task_id,
            planning,
            evening_intent,
            today_order,
        } => {
            if *user_id != actor {
                return Err(ApiError::new(
                    "permission_denied",
                    "cannot modify another user's personal task plan",
                ));
            }
            let tid = Uuid::from(*task_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let mut task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;

            state.check_parent_read_access(task.parent, actor)?;

            // Validate incoming plan invariants against local `today` when provided.
            if let Some(today_date) = ctx.today {
                let candidate = UserTaskPlan {
                    user_id: *user_id,
                    task_id: *task_id,
                    planning: *planning,
                    evening_intent: *evening_intent,
                    today_order: None,
                    updated_at: meta.timestamp_ms,
                };
                candidate
                    .validate(today_date)
                    .map_err(domain_error_to_api_error)?;
            }

            let pid = plan_entity_uuid(*user_id, *task_id);
            let mut plan = state
                .workspace
                .user_task_plans
                .get(&(*user_id, *task_id))
                .cloned()
                .unwrap_or(UserTaskPlan {
                    user_id: *user_id,
                    task_id: *task_id,
                    planning: *planning,
                    evening_intent: *evening_intent,
                    today_order: None,
                    updated_at: meta.timestamp_ms,
                });

            if state.lww_wins(EntityKind::UserTaskPlan, pid, FieldKey::Planning, stamp) {
                plan.planning = *planning;
                plan.evening_intent = *evening_intent;
                state.field_clocks.insert(
                    (EntityKind::UserTaskPlan, pid, FieldKey::EveningIntent),
                    stamp,
                );
            }

            match today_order {
                FieldPatch::Set(pos) => {
                    if state.lww_wins(EntityKind::UserTaskPlan, pid, FieldKey::TodayOrder, stamp) {
                        plan.today_order = Some(pos.clone());
                    }
                    state.apply_order_entry_lww(
                        OrderContext::PersonalToday(*user_id),
                        tid,
                        Some(pos.clone()),
                        stamp,
                    );
                }
                FieldPatch::Clear => {
                    if state.lww_wins(EntityKind::UserTaskPlan, pid, FieldKey::TodayOrder, stamp) {
                        plan.today_order = None;
                    }
                    state.apply_order_entry_lww(
                        OrderContext::PersonalToday(*user_id),
                        tid,
                        None,
                        stamp,
                    );
                }
                FieldPatch::Unchanged => {}
            }

            if state.lww_wins(EntityKind::UserTaskPlan, pid, FieldKey::UpdatedMeta, stamp) {
                plan.updated_at = stamp.timestamp_ms;
            }
            state
                .workspace
                .user_task_plans
                .insert((*user_id, *task_id), plan);

            // Setting a scheduled date or Someday transitions Inbox -> Processed when actor can write the task.
            let can_write_task = state
                .check_parent_write_access(task.parent, actor, "")
                .is_ok();
            if can_write_task
                && task.processing == ProcessingState::Inbox
                && matches!(
                    planning,
                    PlanningBucket::Scheduled(_) | PlanningBucket::Someday
                )
                && state.lww_wins(EntityKind::Task, tid, FieldKey::Processing, stamp)
            {
                task.processing = ProcessingState::Processed;
                state.apply_task_updated_meta(&mut task, stamp, actor);
                state.workspace.tasks.insert(*task_id, task);
            }

            Ok(false)
        }

        DomainAction::AssignDeadline { task_id, deadline } => {
            let tid = Uuid::from(*task_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let mut task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;
            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot mutate shared task deadline",
            )?;

            if state.lww_wins(EntityKind::Task, tid, FieldKey::Deadline, stamp) {
                task.deadline = *deadline;
            }
            state.apply_task_updated_meta(&mut task, stamp, actor);
            state.workspace.tasks.insert(*task_id, task);
            Ok(false)
        }

        DomainAction::SetEffort {
            task_id,
            effort_minutes,
        } => {
            let tid = Uuid::from(*task_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let mut task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;
            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot mutate shared task effort",
            )?;

            if state.lww_wins(EntityKind::Task, tid, FieldKey::EffortMinutes, stamp) {
                task.effort_minutes = *effort_minutes;
            }
            state.apply_task_updated_meta(&mut task, stamp, actor);
            state.workspace.tasks.insert(*task_id, task);
            Ok(false)
        }

        DomainAction::MoveTask {
            task_id,
            parent,
            processing,
        } => {
            let tid = Uuid::from(*task_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let mut task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;
            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot move shared task",
            )?;
            state.validate_parent_exists(*parent)?;
            state.check_parent_write_access(
                *parent,
                actor,
                "viewer role cannot move task into shared container",
            )?;

            state.ensure_task_cascade_baseline(*task_id);
            if state.lww_wins(EntityKind::Task, tid, FieldKey::Parent, stamp) {
                task.parent = *parent;
            }
            if state.lww_wins(EntityKind::Task, tid, FieldKey::Processing, stamp) {
                task.processing = *processing;
            }
            state.apply_task_updated_meta(&mut task, stamp, actor);
            state.workspace.tasks.insert(*task_id, task);
            state.record_task_parent_write(*task_id, stamp, *parent);
            state.reconcile_task_heading_cascades(*task_id);
            Ok(false)
        }

        DomainAction::CompleteTask {
            task_id,
            completed_by,
        } => {
            let tid = Uuid::from(*task_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let mut task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;
            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot complete shared task",
            )?;

            state.ensure_task_cascade_baseline(*task_id);
            if state.lww_wins(EntityKind::Task, tid, FieldKey::Lifecycle, stamp) {
                task.lifecycle = LifecycleState::Completed {
                    at: meta.timestamp_ms,
                };
                task.completed_by = Some(*completed_by);
            }
            let immediate_log = state.workspace.logging_policy == LoggingPolicy::Immediate;
            if immediate_log && state.lww_wins(EntityKind::Task, tid, FieldKey::LoggedAt, stamp) {
                task.logged_at = Some(meta.timestamp_ms);
            }
            state.apply_task_updated_meta(&mut task, stamp, actor);
            state.workspace.tasks.insert(*task_id, task);
            state.record_task_lifecycle_write(*task_id, stamp, false);
            if immediate_log {
                state.record_task_logged_write(*task_id, stamp, true);
            }
            state.reconcile_task_heading_cascades(*task_id);
            Ok(false)
        }

        DomainAction::CancelTask { task_id } => {
            let tid = Uuid::from(*task_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let mut task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;
            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot cancel shared task",
            )?;

            state.ensure_task_cascade_baseline(*task_id);
            if state.lww_wins(EntityKind::Task, tid, FieldKey::Lifecycle, stamp) {
                task.lifecycle = LifecycleState::Canceled {
                    at: meta.timestamp_ms,
                };
                task.completed_by = None;
            }
            let immediate_log = state.workspace.logging_policy == LoggingPolicy::Immediate;
            if immediate_log && state.lww_wins(EntityKind::Task, tid, FieldKey::LoggedAt, stamp) {
                task.logged_at = Some(meta.timestamp_ms);
            }
            state.apply_task_updated_meta(&mut task, stamp, actor);
            state.workspace.tasks.insert(*task_id, task);
            state.record_task_lifecycle_write(*task_id, stamp, false);
            if immediate_log {
                state.record_task_logged_write(*task_id, stamp, true);
            }
            state.reconcile_task_heading_cascades(*task_id);
            Ok(false)
        }

        DomainAction::ReopenTask { task_id } => {
            let tid = Uuid::from(*task_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let mut task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;
            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot reopen shared task",
            )?;

            state.ensure_task_cascade_baseline(*task_id);
            if state.lww_wins(EntityKind::Task, tid, FieldKey::Lifecycle, stamp) {
                task.lifecycle = LifecycleState::Open;
                task.completed_by = None;
            }
            if state.lww_wins(EntityKind::Task, tid, FieldKey::LoggedAt, stamp) {
                task.logged_at = None;
            }
            state.apply_task_updated_meta(&mut task, stamp, actor);
            state.workspace.tasks.insert(*task_id, task);
            state.record_task_lifecycle_write(*task_id, stamp, true);
            state.record_task_logged_write(*task_id, stamp, false);
            state.reconcile_task_heading_cascades(*task_id);
            Ok(false)
        }

        DomainAction::LogCompleted {
            task_ids,
            project_ids,
        } => {
            let task_ids = dedup_preserve_order(task_ids);
            let project_ids = dedup_preserve_order(project_ids);

            for &task_id in &task_ids {
                let tid = Uuid::from(task_id);
                state.check_not_purged(EntityKind::Task, tid)?;
                let task = state
                    .workspace
                    .tasks
                    .get(&task_id)
                    .ok_or_else(|| not_found_err("task", task_id))?;
                state.check_parent_write_access(
                    task.parent,
                    actor,
                    "viewer role cannot log shared task",
                )?;
                let superseded_lifecycle = state
                    .current_stamp(EntityKind::Task, tid, FieldKey::Lifecycle)
                    .is_some_and(|s| s > stamp);
                if !task.lifecycle.is_terminal() && !superseded_lifecycle {
                    return Err(ApiError::new(
                        "invalid_transition",
                        format!("cannot log open task: {task_id}"),
                    ));
                }
            }
            for &project_id in &project_ids {
                let pid = Uuid::from(project_id);
                state.check_not_purged(EntityKind::Project, pid)?;
                let project = state
                    .workspace
                    .projects
                    .get(&project_id)
                    .ok_or_else(|| not_found_err("project", project_id))?;
                state.check_project_write_access(project_id, actor)?;
                let superseded_lifecycle = state
                    .current_stamp(EntityKind::Project, pid, FieldKey::Lifecycle)
                    .is_some_and(|s| s > stamp);
                if !project.lifecycle.is_terminal() && !superseded_lifecycle {
                    return Err(ApiError::new(
                        "invalid_transition",
                        format!("cannot log open project: {project_id}"),
                    ));
                }
            }

            for task_id in task_ids {
                let tid = Uuid::from(task_id);
                state.ensure_task_cascade_baseline(task_id);
                let mut task = state.workspace.tasks[&task_id].clone();
                if state.lww_wins(EntityKind::Task, tid, FieldKey::LoggedAt, stamp) {
                    task.logged_at = Some(meta.timestamp_ms);
                }
                state.apply_task_updated_meta(&mut task, stamp, actor);
                state.workspace.tasks.insert(task_id, task);
                state.record_task_logged_write(task_id, stamp, true);
                state.reconcile_task_heading_cascades(task_id);
            }
            for project_id in project_ids {
                let pid = Uuid::from(project_id);
                let mut project = state.workspace.projects[&project_id].clone();
                if state.lww_wins(EntityKind::Project, pid, FieldKey::LoggedAt, stamp) {
                    project.logged_at = Some(meta.timestamp_ms);
                }
                state.apply_project_updated_meta(&mut project, stamp, actor);
                state.workspace.projects.insert(project_id, project);
            }
            Ok(false)
        }

        DomainAction::TrashTask { task_id } => {
            let tid = Uuid::from(*task_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let mut task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;
            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot trash shared task",
            )?;

            state.ensure_task_cascade_baseline(*task_id);
            if state.lww_wins(EntityKind::Task, tid, FieldKey::TrashedAt, stamp) {
                task.trashed_at = Some(meta.timestamp_ms);
                state.tombstones.insert(
                    (EntityKind::Task, tid),
                    TombstoneRecord {
                        trashed_at: Some(meta.timestamp_ms),
                        purged_at: None,
                        tombstone_hlc: stamp.hlc(),
                    },
                );
            }
            state.apply_task_updated_meta(&mut task, stamp, actor);
            state.workspace.tasks.insert(*task_id, task);
            state.record_task_trashed_write(
                *task_id,
                stamp,
                TaskTrashedDirectOp::Trash(meta.timestamp_ms),
            );
            state.reconcile_task_heading_cascades(*task_id);
            Ok(false)
        }

        DomainAction::RestoreTask { task_id } => {
            let tid = Uuid::from(*task_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let mut task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;
            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot restore shared task",
            )?;

            state.ensure_task_cascade_baseline(*task_id);
            if state.lww_wins(EntityKind::Task, tid, FieldKey::TrashedAt, stamp) {
                task.trashed_at = None;
                state.tombstones.remove(&(EntityKind::Task, tid));
                for links in state.workspace.heading_trash_links.values_mut() {
                    links.retain(|&id| id != *task_id);
                }
                state
                    .workspace
                    .heading_trash_links
                    .retain(|_, ids| !ids.is_empty());
            }
            state.apply_task_updated_meta(&mut task, stamp, actor);
            state.workspace.tasks.insert(*task_id, task);
            state.record_task_trashed_write(*task_id, stamp, TaskTrashedDirectOp::Restore);
            state.reconcile_task_heading_cascades(*task_id);
            Ok(false)
        }

        DomainAction::PurgeTrashed { target } => match *target {
            PurgeTarget::Task(task_id) => {
                let tid = Uuid::from(task_id);
                if let Some(existing) = state.tombstones.get_mut(&(EntityKind::Task, tid))
                    && existing.is_purged()
                {
                    // Idempotent concurrent purge from another device: keep permanent tombstone.
                    if stamp.hlc() > existing.tombstone_hlc {
                        existing.tombstone_hlc = stamp.hlc();
                    }
                    return Ok(false);
                }

                let task = state
                    .workspace
                    .tasks
                    .get(&task_id)
                    .cloned()
                    .ok_or_else(|| not_found_err("task", task_id))?;
                state.check_parent_write_access(
                    task.parent,
                    actor,
                    "viewer role cannot purge shared task",
                )?;
                DomainAction::validate_purge_trashed(meta, ctx.capabilities, task.trashed_at)
                    .map_err(domain_error_to_api_error)?;

                state.purge_task_cascade(task_id);
                state.tombstones.insert(
                    (EntityKind::Task, tid),
                    TombstoneRecord {
                        trashed_at: task.trashed_at,
                        purged_at: Some(meta.timestamp_ms),
                        tombstone_hlc: stamp.hlc(),
                    },
                );
                Ok(false)
            }
            PurgeTarget::Project(project_id) => {
                let pid = Uuid::from(project_id);
                if let Some(existing) = state.tombstones.get_mut(&(EntityKind::Project, pid))
                    && existing.is_purged()
                {
                    if stamp.hlc() > existing.tombstone_hlc {
                        existing.tombstone_hlc = stamp.hlc();
                    }
                    return Ok(false);
                }

                let project = state
                    .workspace
                    .projects
                    .get(&project_id)
                    .cloned()
                    .ok_or_else(|| not_found_err("project", project_id))?;
                state.check_project_write_access(project_id, actor)?;
                DomainAction::validate_purge_trashed(meta, ctx.capabilities, project.trashed_at)
                    .map_err(domain_error_to_api_error)?;

                let heading_ids: Vec<HeadingId> = state
                    .workspace
                    .headings
                    .values()
                    .filter(|h| h.project_id == project_id)
                    .map(|h| h.id)
                    .collect();
                for hid in &heading_ids {
                    let trashed_at = state
                        .workspace
                        .headings
                        .remove(hid)
                        .and_then(|h| h.trashed_at);
                    state.workspace.heading_trash_links.remove(hid);
                    state.record_heading_trash_op(*hid, stamp, HeadingTrashOp::Purged);
                    let hu = Uuid::from(*hid);
                    state.workspace.order_entries.retain(|&(ctx, item_id), _| {
                        item_id != hu && ctx != OrderContext::Heading(*hid)
                    });
                    state.tombstones.insert(
                        (EntityKind::Heading, hu),
                        TombstoneRecord {
                            trashed_at,
                            purged_at: Some(meta.timestamp_ms),
                            tombstone_hlc: stamp.hlc(),
                        },
                    );
                }

                let child_tasks: Vec<(TaskId, bool)> = state
                    .workspace
                    .tasks
                    .values()
                    .filter(|t| {
                        matches!(t.parent, Some(TaskParent::Project { project_id: p, .. }) if p == project_id)
                    })
                    .map(|t| (t.id, t.is_trashed()))
                    .collect();
                for (child_id, is_trashed) in child_tasks {
                    if is_trashed {
                        let trashed_at = state.workspace.tasks[&child_id].trashed_at;
                        state.purge_task_cascade(child_id);
                        state.tombstones.insert(
                            (EntityKind::Task, Uuid::from(child_id)),
                            TombstoneRecord {
                                trashed_at,
                                purged_at: Some(meta.timestamp_ms),
                                tombstone_hlc: stamp.hlc(),
                            },
                        );
                    } else if let Some(mut child) = state.workspace.tasks.get(&child_id).cloned() {
                        let cid = Uuid::from(child_id);
                        state.ensure_task_cascade_baseline(child_id);
                        // Unconditionally detach any child task referencing a permanently purged project
                        // so no dangling parent pointer can remain regardless of parent clock ordering.
                        child.parent = None;
                        let _ = state.lww_wins(EntityKind::Task, cid, FieldKey::Parent, stamp);
                        state.apply_task_updated_meta(&mut child, stamp, actor);
                        state.workspace.tasks.insert(child_id, child);
                        state.record_task_parent_write(child_id, stamp, None);
                    }
                }

                state.workspace.projects.remove(&project_id);
                state.workspace.project_trash_links.remove(&project_id);
                state.workspace.order_entries.retain(|&(ctx, item_id), _| {
                    item_id != pid && ctx != OrderContext::Project(project_id)
                });
                state.tombstones.insert(
                    (EntityKind::Project, pid),
                    TombstoneRecord {
                        trashed_at: project.trashed_at,
                        purged_at: Some(meta.timestamp_ms),
                        tombstone_hlc: stamp.hlc(),
                    },
                );
                Ok(false)
            }
            PurgeTarget::Heading(heading_id) => {
                let hid = Uuid::from(heading_id);
                if let Some(existing) = state.tombstones.get_mut(&(EntityKind::Heading, hid))
                    && existing.is_purged()
                {
                    if stamp.hlc() > existing.tombstone_hlc {
                        existing.tombstone_hlc = stamp.hlc();
                    }
                    return Ok(false);
                }

                let heading = state
                    .workspace
                    .headings
                    .get(&heading_id)
                    .cloned()
                    .ok_or_else(|| not_found_err("heading", heading_id))?;
                state.check_not_purged(EntityKind::Project, Uuid::from(heading.project_id))?;
                state.check_project_write_access(heading.project_id, actor)?;
                DomainAction::validate_purge_trashed(meta, ctx.capabilities, heading.trashed_at)
                    .map_err(domain_error_to_api_error)?;

                let child_task_ids: Vec<TaskId> = state
                    .workspace
                    .tasks
                    .values()
                    .filter(|t| {
                        matches!(
                            t.parent,
                            Some(TaskParent::Project {
                                heading_id: Some(h),
                                ..
                            }) if h == heading_id
                        )
                    })
                    .map(|t| t.id)
                    .collect();
                for child_id in child_task_ids {
                    if let Some(mut child) = state.workspace.tasks.get(&child_id).cloned()
                        && let Some(TaskParent::Project { project_id, .. }) = child.parent
                    {
                        state.ensure_task_cascade_baseline(child_id);
                        let detached = Some(TaskParent::Project {
                            project_id,
                            heading_id: None,
                        });
                        child.parent = detached;
                        let cid = Uuid::from(child_id);
                        let _ = state.lww_wins(EntityKind::Task, cid, FieldKey::Parent, stamp);
                        state.apply_task_updated_meta(&mut child, stamp, actor);
                        state.workspace.tasks.insert(child_id, child);
                        state.record_task_parent_write(child_id, stamp, detached);
                    }
                }

                let template_ids: Vec<RepeatTemplateId> = state
                    .workspace
                    .repeat_templates
                    .values()
                    .filter(|tpl| {
                        matches!(
                            tpl.parent,
                            Some(TaskParent::Project {
                                heading_id: Some(h),
                                ..
                            }) if h == heading_id
                        )
                    })
                    .map(|tpl| tpl.id)
                    .collect();
                for tpl_id in template_ids {
                    if let Some(mut tpl) = state.workspace.repeat_templates.get(&tpl_id).cloned()
                        && let Some(TaskParent::Project { project_id, .. }) = tpl.parent
                    {
                        tpl.parent = Some(TaskParent::Project {
                            project_id,
                            heading_id: None,
                        });
                        let tid = Uuid::from(tpl_id);
                        let _ = state.lww_wins(
                            EntityKind::RepeatTemplate,
                            tid,
                            FieldKey::Parent,
                            stamp,
                        );
                        if state.lww_wins(
                            EntityKind::RepeatTemplate,
                            tid,
                            FieldKey::UpdatedMeta,
                            stamp,
                        ) {
                            tpl.updated_at = stamp.timestamp_ms;
                        }
                        state.workspace.repeat_templates.insert(tpl_id, tpl);
                    }
                }

                state.workspace.headings.remove(&heading_id);
                state.workspace.heading_trash_links.remove(&heading_id);
                state.record_heading_trash_op(heading_id, stamp, HeadingTrashOp::Purged);
                state.workspace.order_entries.retain(|&(ctx, item_id), _| {
                    item_id != hid && ctx != OrderContext::Heading(heading_id)
                });
                state.tombstones.insert(
                    (EntityKind::Heading, hid),
                    TombstoneRecord {
                        trashed_at: heading.trashed_at,
                        purged_at: Some(meta.timestamp_ms),
                        tombstone_hlc: stamp.hlc(),
                    },
                );
                Ok(false)
            }
        },

        DomainAction::ConvertTaskToProject {
            task_id,
            new_project_id,
            area_id,
        } => {
            let tid = Uuid::from(*task_id);
            let pid = Uuid::from(*new_project_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            state.check_not_purged(EntityKind::Project, pid)?;
            let task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;
            if task.is_trashed() {
                return Err(ApiError::new(
                    "invalid_transition",
                    format!("cannot convert trashed task to project: {task_id}"),
                ));
            }
            if state.workspace.projects.contains_key(new_project_id) {
                return Err(ApiError::new(
                    "invalid_transition",
                    format!("project already exists: {new_project_id}"),
                ));
            }
            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot convert shared task to project",
            )?;

            // Resolve inherited Area: explicit override > task's Area parent > task's Project's Area.
            let resolved_area_id = match *area_id {
                Some(aid) => Some(aid),
                None => match task.parent {
                    Some(TaskParent::Area(aid)) => Some(aid),
                    Some(TaskParent::Project { project_id, .. }) => state
                        .workspace
                        .projects
                        .get(&project_id)
                        .and_then(|p| p.area_id),
                    None => None,
                },
            };
            if let Some(aid) = resolved_area_id {
                if !state.workspace.areas.contains_key(&aid) {
                    return Err(not_found_err("area", aid));
                }
                state.check_area_write_access(aid, actor)?;
            }

            // Inherit schedule (`planning`, `evening_intent`) from actor's plan (or first existing plan).
            let inherited_plan = state
                .workspace
                .user_task_plans
                .get(&(actor, *task_id))
                .or_else(|| {
                    state
                        .workspace
                        .user_task_plans
                        .values()
                        .find(|p| p.task_id == *task_id)
                })
                .cloned();
            let (planning, evening_intent) = inherited_plan
                .map(|p| (p.planning, p.evening_intent))
                .unwrap_or((PlanningBucket::Active, false));

            let project = Project {
                id: *new_project_id,
                title: task.title.clone(),
                notes: task.notes.clone(),
                area_id: resolved_area_id,
                planning,
                deadline: task.deadline,
                evening_intent,
                lifecycle: task.lifecycle,
                logged_at: task.logged_at,
                trashed_at: None,
                tag_ids: task.tag_ids.clone(),
                created_by: actor,
                updated_by: actor,
                created_at: meta.timestamp_ms,
                updated_at: meta.timestamp_ms,
            };
            state.workspace.projects.insert(*new_project_id, project);
            state.seed_project_clocks(pid, stamp);
            state.note_states.insert(
                (EntityKind::Project, pid),
                NoteMergeState::new(task.notes.clone()),
            );

            // Promote checklist items into deterministic child tasks matching reduce_convert_task_to_project.
            let sorted_checklist = ordered_checklist_items_sync(&state.workspace, *task_id);
            let seed = u64::from_le_bytes(
                meta.op_id.as_uuid().as_bytes()[..8]
                    .try_into()
                    .expect("uuid has 16 bytes"),
            );
            let child_keys = rebalance_keys(sorted_checklist.len(), seed);

            for (item, position) in sorted_checklist.into_iter().zip(child_keys) {
                let child_task_id = TaskId::from_uuid(Uuid::new_v5(
                    &meta.op_id.as_uuid(),
                    item.id.as_uuid().as_bytes(),
                ));
                let child_tid = Uuid::from(child_task_id);
                let (lifecycle, completed_by) = if item.completed {
                    (
                        LifecycleState::Completed {
                            at: meta.timestamp_ms,
                        },
                        Some(actor),
                    )
                } else {
                    (LifecycleState::Open, None)
                };
                let child_task = Task {
                    id: child_task_id,
                    title: item.text.clone(),
                    notes: String::new(),
                    processing: ProcessingState::Processed,
                    parent: Some(TaskParent::Project {
                        project_id: *new_project_id,
                        heading_id: None,
                    }),
                    deadline: None,
                    effort_minutes: None,
                    lifecycle,
                    logged_at: None,
                    trashed_at: None,
                    assignee_id: None,
                    created_by: actor,
                    updated_by: actor,
                    completed_by,
                    repeat_occurrence: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                    created_at: meta.timestamp_ms,
                    updated_at: meta.timestamp_ms,
                };
                state.workspace.tasks.insert(child_task_id, child_task);
                state.seed_task_clocks(child_tid, stamp);
                state.note_states.insert(
                    (EntityKind::Task, child_tid),
                    NoteMergeState::new(String::new()),
                );
                state.apply_order_entry_lww(
                    OrderContext::Project(*new_project_id),
                    child_tid,
                    Some(position),
                    stamp,
                );
                state.tombstones.insert(
                    (EntityKind::ChecklistItem, Uuid::from(item.id)),
                    TombstoneRecord {
                        trashed_at: None,
                        purged_at: Some(meta.timestamp_ms),
                        tombstone_hlc: stamp.hlc(),
                    },
                );
            }

            state.purge_task_cascade(*task_id);
            state.tombstones.insert(
                (EntityKind::Task, tid),
                TombstoneRecord {
                    trashed_at: None,
                    purged_at: Some(meta.timestamp_ms),
                    tombstone_hlc: stamp.hlc(),
                },
            );
            Ok(false)
        }

        DomainAction::CreateProject {
            project_id,
            title,
            notes,
            area_id,
            planning,
            deadline,
            tag_ids,
        } => {
            let pid = Uuid::from(*project_id);
            state.check_not_purged(EntityKind::Project, pid)?;
            let trimmed = title.trim();
            if trimmed.is_empty() {
                return Err(ApiError::new(
                    "invalid_input",
                    "project title must not be empty",
                ));
            }
            if let Some(aid) = area_id {
                if !state.workspace.areas.contains_key(aid) {
                    return Err(not_found_err("area", aid));
                }
                state.check_area_write_access(*aid, actor)?;
            }

            if let Some(mut existing) = state.workspace.projects.get(project_id).cloned() {
                state.check_project_write_access(*project_id, actor)?;
                if let Some(old_aid) = existing.area_id {
                    state.check_area_write_access(old_aid, actor)?;
                }
                if state.lww_wins(EntityKind::Project, pid, FieldKey::Title, stamp) {
                    existing.title = trimmed.to_string();
                }
                if state.lww_wins(EntityKind::Project, pid, FieldKey::AreaId, stamp) {
                    existing.area_id = *area_id;
                }
                if state.lww_wins(EntityKind::Project, pid, FieldKey::Planning, stamp) {
                    existing.planning = *planning;
                }
                if state.lww_wins(EntityKind::Project, pid, FieldKey::Deadline, stamp) {
                    existing.deadline = *deadline;
                }
                if state.lww_wins(EntityKind::Project, pid, FieldKey::TagIds, stamp) {
                    existing.tag_ids = state.projected_tag_ids(tag_ids);
                }
                let initial_create_stamp = state
                    .current_stamp(EntityKind::Project, pid, FieldKey::CreatedMeta)
                    .unwrap_or_else(|| FieldStamp::initial(existing.created_at));
                let merge_res = state
                    .note_states
                    .entry((EntityKind::Project, pid))
                    .or_insert_with(|| NoteMergeState::new(existing.notes.clone()))
                    .record_concurrent_create(initial_create_stamp, stamp, notes.clone());
                existing.notes = merge_res.merged;
                let _ = state.lww_wins(EntityKind::Project, pid, FieldKey::Notes, stamp);
                if state.lww_min_wins(EntityKind::Project, pid, FieldKey::CreatedMeta, stamp) {
                    existing.created_at = meta.timestamp_ms;
                    existing.created_by = actor;
                }
                state.apply_project_updated_meta(&mut existing, stamp, actor);
                state.workspace.projects.insert(*project_id, existing);
                return Ok(merge_res.had_conflict);
            }

            let project = Project {
                id: *project_id,
                title: trimmed.to_string(),
                notes: notes.clone(),
                area_id: *area_id,
                planning: *planning,
                deadline: *deadline,
                evening_intent: false,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                tag_ids: state.projected_tag_ids(tag_ids),
                created_by: actor,
                updated_by: actor,
                created_at: meta.timestamp_ms,
                updated_at: meta.timestamp_ms,
            };
            state.workspace.projects.insert(*project_id, project);
            state.seed_project_clocks(pid, stamp);
            state.note_states.insert(
                (EntityKind::Project, pid),
                NoteMergeState::new(notes.clone()),
            );
            Ok(false)
        }

        DomainAction::UpdateProject {
            project_id,
            title,
            notes,
            area_id,
            planning,
            deadline,
            evening_intent,
        } => {
            let pid = Uuid::from(*project_id);
            state.check_not_purged(EntityKind::Project, pid)?;
            let mut project = state
                .workspace
                .projects
                .get(project_id)
                .cloned()
                .ok_or_else(|| not_found_err("project", project_id))?;
            state.check_project_write_access(*project_id, actor)?;

            if let FieldPatch::Set(aid) = area_id {
                if !state.workspace.areas.contains_key(aid) {
                    return Err(not_found_err("area", aid));
                }
                state.check_area_write_access(*aid, actor)?;
            }

            if let Some(new_title) = title
                && new_title.trim().is_empty()
            {
                return Err(ApiError::new(
                    "invalid_input",
                    "project title must not be empty",
                ));
            }

            // Validate `evening_intent` invariants before mutating any fields or clocks.
            let target_planning = planning.unwrap_or(project.planning);
            if let Some(true) = evening_intent {
                if !matches!(target_planning, PlanningBucket::Scheduled(_)) {
                    return Err(ApiError::new(
                        "invalid_transition",
                        "project evening_intent requires a scheduled planning bucket",
                    ));
                }
                if let Some(today_date) = ctx.today
                    && target_planning != PlanningBucket::Scheduled(today_date)
                {
                    return Err(ApiError::new(
                        "invalid_transition",
                        "project evening_intent is only valid when scheduled on today's date",
                    ));
                }
            }

            if let Some(new_title) = title
                && state.lww_wins(EntityKind::Project, pid, FieldKey::Title, stamp)
            {
                project.title = new_title.trim().to_string();
            }

            let mut note_conflict = false;
            if let Some(new_notes) = notes {
                let merge_res = state
                    .note_states
                    .entry((EntityKind::Project, pid))
                    .or_insert_with(|| NoteMergeState::new(project.notes.clone()))
                    .record_edit(stamp, new_notes.clone());
                project.notes = merge_res.merged;
                note_conflict = merge_res.had_conflict;
                let _ = state.lww_wins(EntityKind::Project, pid, FieldKey::Notes, stamp);
            }

            if !matches!(area_id, FieldPatch::Unchanged)
                && state.lww_wins(EntityKind::Project, pid, FieldKey::AreaId, stamp)
            {
                apply_field_patch(&mut project.area_id, area_id.clone());
            }
            if let Some(new_planning) = planning
                && state.lww_wins(EntityKind::Project, pid, FieldKey::Planning, stamp)
            {
                let planning_changed = *new_planning != project.planning;
                project.planning = *new_planning;
                if evening_intent.is_none()
                    && (!matches!(new_planning, PlanningBucket::Scheduled(_))
                        || planning_changed
                        || ctx.today.is_some_and(|today_date| {
                            *new_planning != PlanningBucket::Scheduled(today_date)
                        }))
                    && state.lww_wins(EntityKind::Project, pid, FieldKey::EveningIntent, stamp)
                {
                    project.evening_intent = false;
                }
            }
            if !matches!(deadline, FieldPatch::Unchanged)
                && state.lww_wins(EntityKind::Project, pid, FieldKey::Deadline, stamp)
            {
                apply_field_patch(&mut project.deadline, deadline.clone());
            }
            if let Some(new_evening) = evening_intent
                && state.lww_wins(EntityKind::Project, pid, FieldKey::EveningIntent, stamp)
            {
                project.evening_intent = *new_evening
                    && matches!(project.planning, PlanningBucket::Scheduled(_))
                    && ctx.today.is_none_or(|today_date| {
                        project.planning == PlanningBucket::Scheduled(today_date)
                    });
            }

            state.apply_project_updated_meta(&mut project, stamp, actor);
            state.workspace.projects.insert(*project_id, project);
            Ok(note_conflict)
        }

        DomainAction::CompleteProject { project_id } => {
            let pid = Uuid::from(*project_id);
            state.check_not_purged(EntityKind::Project, pid)?;
            let mut project = state
                .workspace
                .projects
                .get(project_id)
                .cloned()
                .ok_or_else(|| not_found_err("project", project_id))?;
            state.check_project_write_access(*project_id, actor)?;

            if state.lww_wins(EntityKind::Project, pid, FieldKey::Lifecycle, stamp) {
                project.lifecycle = LifecycleState::Completed {
                    at: meta.timestamp_ms,
                };
            }
            if state.workspace.logging_policy == LoggingPolicy::Immediate
                && state.lww_wins(EntityKind::Project, pid, FieldKey::LoggedAt, stamp)
            {
                project.logged_at = Some(meta.timestamp_ms);
            }
            state.apply_project_updated_meta(&mut project, stamp, actor);
            state.workspace.projects.insert(*project_id, project);
            Ok(false)
        }

        DomainAction::CreateArea {
            area_id,
            name,
            tag_ids,
        } => {
            let aid = Uuid::from(*area_id);
            let trimmed = name.trim();
            if let Some(mut existing) = state.workspace.areas.get(area_id).cloned() {
                state.check_area_write_access(*area_id, actor)?;
                if state.lww_wins(EntityKind::Area, aid, FieldKey::Name, stamp) {
                    existing.name = trimmed.to_string();
                }
                if state.lww_wins(EntityKind::Area, aid, FieldKey::TagIds, stamp) {
                    existing.tag_ids = state.projected_tag_ids(tag_ids);
                }
                if state.lww_min_wins(EntityKind::Area, aid, FieldKey::CreatedMeta, stamp) {
                    existing.created_at = meta.timestamp_ms;
                    existing.created_by = actor;
                }
                if state.lww_wins(EntityKind::Area, aid, FieldKey::UpdatedMeta, stamp) {
                    existing.updated_at = stamp.timestamp_ms;
                    existing.updated_by = actor;
                }
                state.workspace.areas.insert(*area_id, existing);
                return Ok(false);
            }

            let area = Area {
                id: *area_id,
                name: trimmed.to_string(),
                tag_ids: state.projected_tag_ids(tag_ids),
                created_by: actor,
                updated_by: actor,
                created_at: meta.timestamp_ms,
                updated_at: meta.timestamp_ms,
            };
            state.workspace.areas.insert(*area_id, area);
            for field in [
                FieldKey::Name,
                FieldKey::TagIds,
                FieldKey::CreatedMeta,
                FieldKey::UpdatedMeta,
            ] {
                state
                    .field_clocks
                    .insert((EntityKind::Area, aid, field), stamp);
            }
            Ok(false)
        }

        DomainAction::UpdateArea { area_id, name } => {
            let aid = Uuid::from(*area_id);
            let mut area = state
                .workspace
                .areas
                .get(area_id)
                .cloned()
                .ok_or_else(|| not_found_err("area", area_id))?;
            state.check_area_write_access(*area_id, actor)?;

            if state.lww_wins(EntityKind::Area, aid, FieldKey::Name, stamp) {
                area.name = name.trim().to_string();
            }
            if state.lww_wins(EntityKind::Area, aid, FieldKey::UpdatedMeta, stamp) {
                area.updated_at = stamp.timestamp_ms;
                area.updated_by = actor;
            }
            state.workspace.areas.insert(*area_id, area);
            Ok(false)
        }

        DomainAction::CreateHeading {
            heading_id,
            project_id,
            title,
        } => {
            let pid = Uuid::from(*project_id);
            state.check_not_purged(EntityKind::Project, pid)?;
            if !state.workspace.projects.contains_key(project_id) {
                return Err(not_found_err("project", project_id));
            }
            state.check_project_write_access(*project_id, actor)?;
            let trimmed = title.trim();
            if trimmed.is_empty() {
                return Err(ApiError::new(
                    "invalid_input",
                    "heading title must not be empty",
                ));
            }

            let hid = Uuid::from(*heading_id);
            state.check_not_purged(EntityKind::Heading, hid)?;
            if let Some(mut existing) = state.workspace.headings.get(heading_id).cloned() {
                state.check_not_purged(EntityKind::Project, Uuid::from(existing.project_id))?;
                state.check_project_write_access(existing.project_id, actor)?;
                if state.lww_wins(EntityKind::Heading, hid, FieldKey::ProjectId, stamp) {
                    existing.project_id = *project_id;
                }
                if state.lww_wins(EntityKind::Heading, hid, FieldKey::Title, stamp) {
                    existing.title = trimmed.to_string();
                }
                if state.lww_min_wins(EntityKind::Heading, hid, FieldKey::CreatedMeta, stamp) {
                    existing.created_at = meta.timestamp_ms;
                }
                if state.lww_wins(EntityKind::Heading, hid, FieldKey::UpdatedMeta, stamp) {
                    existing.updated_at = stamp.timestamp_ms;
                }
                state.workspace.headings.insert(*heading_id, existing);
                return Ok(false);
            }

            let heading = Heading {
                id: *heading_id,
                project_id: *project_id,
                title: trimmed.to_string(),
                archived_at: None,
                trashed_at: None,
                created_at: meta.timestamp_ms,
                updated_at: meta.timestamp_ms,
            };
            state.workspace.headings.insert(*heading_id, heading);
            for field in [
                FieldKey::ProjectId,
                FieldKey::Title,
                FieldKey::ArchivedAt,
                FieldKey::TrashedAt,
                FieldKey::CreatedMeta,
                FieldKey::UpdatedMeta,
            ] {
                state
                    .field_clocks
                    .insert((EntityKind::Heading, hid, field), stamp);
            }
            Ok(false)
        }

        DomainAction::RenameHeading { heading_id, title } => {
            let hid = Uuid::from(*heading_id);
            state.check_not_purged(EntityKind::Heading, hid)?;
            let mut heading = state
                .workspace
                .headings
                .get(heading_id)
                .cloned()
                .ok_or_else(|| not_found_err("heading", heading_id))?;
            state.check_not_purged(EntityKind::Project, Uuid::from(heading.project_id))?;
            state.check_project_write_access(heading.project_id, actor)?;
            let trimmed = title.trim();
            if trimmed.is_empty() {
                return Err(ApiError::new(
                    "invalid_input",
                    "heading title must not be empty",
                ));
            }

            if state.lww_wins(EntityKind::Heading, hid, FieldKey::Title, stamp) {
                heading.title = trimmed.to_string();
            }
            if state.lww_wins(EntityKind::Heading, hid, FieldKey::UpdatedMeta, stamp) {
                heading.updated_at = stamp.timestamp_ms;
            }
            state.workspace.headings.insert(*heading_id, heading);
            Ok(false)
        }

        DomainAction::ArchiveHeading { heading_id } => {
            let hid = Uuid::from(*heading_id);
            state.check_not_purged(EntityKind::Heading, hid)?;
            let mut heading = state
                .workspace
                .headings
                .get(heading_id)
                .cloned()
                .ok_or_else(|| not_found_err("heading", heading_id))?;
            state.check_not_purged(EntityKind::Project, Uuid::from(heading.project_id))?;
            state.check_project_write_access(heading.project_id, actor)?;

            if state.lww_wins(EntityKind::Heading, hid, FieldKey::ArchivedAt, stamp) {
                heading.archived_at = Some(meta.timestamp_ms);
            }
            if state.lww_wins(EntityKind::Heading, hid, FieldKey::UpdatedMeta, stamp) {
                heading.updated_at = stamp.timestamp_ms;
            }
            state.workspace.headings.insert(*heading_id, heading);
            Ok(false)
        }

        DomainAction::UnarchiveHeading { heading_id } => {
            let hid = Uuid::from(*heading_id);
            state.check_not_purged(EntityKind::Heading, hid)?;
            let mut heading = state
                .workspace
                .headings
                .get(heading_id)
                .cloned()
                .ok_or_else(|| not_found_err("heading", heading_id))?;
            state.check_not_purged(EntityKind::Project, Uuid::from(heading.project_id))?;
            state.check_project_write_access(heading.project_id, actor)?;

            if state.lww_wins(EntityKind::Heading, hid, FieldKey::ArchivedAt, stamp) {
                heading.archived_at = None;
            }
            if state.lww_wins(EntityKind::Heading, hid, FieldKey::UpdatedMeta, stamp) {
                heading.updated_at = stamp.timestamp_ms;
            }
            state.workspace.headings.insert(*heading_id, heading);
            Ok(false)
        }

        DomainAction::TrashHeading {
            heading_id,
            trash_open_tasks,
        } => {
            let hid = Uuid::from(*heading_id);
            state.check_not_purged(EntityKind::Heading, hid)?;
            let mut heading = state
                .workspace
                .headings
                .get(heading_id)
                .cloned()
                .ok_or_else(|| not_found_err("heading", heading_id))?;
            state.check_not_purged(EntityKind::Project, Uuid::from(heading.project_id))?;
            state.check_project_write_access(heading.project_id, actor)?;

            let project_id = heading.project_id;
            if state.lww_wins(EntityKind::Heading, hid, FieldKey::TrashedAt, stamp) {
                heading.trashed_at = Some(meta.timestamp_ms);
                state.tombstones.insert(
                    (EntityKind::Heading, hid),
                    TombstoneRecord {
                        trashed_at: Some(meta.timestamp_ms),
                        purged_at: None,
                        tombstone_hlc: stamp.hlc(),
                    },
                );
            }
            if state.lww_wins(EntityKind::Heading, hid, FieldKey::UpdatedMeta, stamp) {
                heading.updated_at = stamp.timestamp_ms;
            }
            state.workspace.headings.insert(*heading_id, heading);

            state.record_heading_trash_op(
                *heading_id,
                stamp,
                HeadingTrashOp::Trash {
                    project_id,
                    trash_open_tasks: *trash_open_tasks,
                    actor,
                },
            );
            state.reconcile_heading_cascades(*heading_id);
            Ok(false)
        }

        DomainAction::RestoreHeading { heading_id } => {
            let hid = Uuid::from(*heading_id);
            state.check_not_purged(EntityKind::Heading, hid)?;
            let mut heading = state
                .workspace
                .headings
                .get(heading_id)
                .cloned()
                .ok_or_else(|| not_found_err("heading", heading_id))?;
            state.check_not_purged(EntityKind::Project, Uuid::from(heading.project_id))?;
            if !state.workspace.projects.contains_key(&heading.project_id) {
                return Err(not_found_err("project", heading.project_id));
            }
            state.check_project_write_access(heading.project_id, actor)?;

            if state.lww_wins(EntityKind::Heading, hid, FieldKey::TrashedAt, stamp) {
                heading.trashed_at = None;
                state.tombstones.remove(&(EntityKind::Heading, hid));
            }
            if state.lww_wins(EntityKind::Heading, hid, FieldKey::UpdatedMeta, stamp) {
                heading.updated_at = stamp.timestamp_ms;
            }
            state.workspace.headings.insert(*heading_id, heading);

            state.record_heading_trash_op(*heading_id, stamp, HeadingTrashOp::Restore { actor });
            state.reconcile_heading_cascades(*heading_id);
            Ok(false)
        }

        DomainAction::UpsertChecklistItem {
            item_id,
            task_id,
            text,
            completed,
        } => {
            let tid = Uuid::from(*task_id);
            let cid = Uuid::from(*item_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            state.check_not_purged(EntityKind::ChecklistItem, cid)?;
            let task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;
            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot modify shared checklist items",
            )?;
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err(ApiError::new(
                    "invalid_input",
                    "checklist item text must not be empty",
                ));
            }

            if let Some(existing) = state.workspace.checklist_items.get(item_id) {
                state.check_not_purged(EntityKind::Task, Uuid::from(existing.task_id))?;
                if let Some(existing_task) = state.workspace.tasks.get(&existing.task_id) {
                    state.check_parent_write_access(
                        existing_task.parent,
                        actor,
                        "viewer role cannot modify shared checklist items",
                    )?;
                }
                if existing.task_id != *task_id {
                    return Err(ApiError::new(
                        "invalid_transition",
                        format!(
                            "checklist item {item_id} already belongs to task {}, cannot reassign to {task_id}",
                            existing.task_id
                        ),
                    ));
                }
            }

            let mut item = state
                .workspace
                .checklist_items
                .get(item_id)
                .cloned()
                .unwrap_or_else(|| ChecklistItem {
                    id: *item_id,
                    task_id: *task_id,
                    text: trimmed.to_string(),
                    completed: *completed,
                    created_at: meta.timestamp_ms,
                    updated_at: meta.timestamp_ms,
                });

            if state.lww_wins(EntityKind::ChecklistItem, cid, FieldKey::Text, stamp) {
                item.text = trimmed.to_string();
            }
            if state.lww_wins(EntityKind::ChecklistItem, cid, FieldKey::Completed, stamp) {
                item.completed = *completed;
            }
            if state.lww_min_wins(EntityKind::ChecklistItem, cid, FieldKey::CreatedMeta, stamp) {
                item.created_at = meta.timestamp_ms;
            }
            if state.lww_wins(EntityKind::ChecklistItem, cid, FieldKey::UpdatedMeta, stamp) {
                item.updated_at = stamp.timestamp_ms;
            }
            state.workspace.checklist_items.insert(*item_id, item);
            Ok(false)
        }

        DomainAction::ToggleChecklistItem { item_id, completed } => {
            let cid = Uuid::from(*item_id);
            state.check_not_purged(EntityKind::ChecklistItem, cid)?;
            let mut item = state
                .workspace
                .checklist_items
                .get(item_id)
                .cloned()
                .ok_or_else(|| not_found_err("checklist_item", item_id))?;
            state.check_not_purged(EntityKind::Task, Uuid::from(item.task_id))?;
            if let Some(task) = state.workspace.tasks.get(&item.task_id) {
                state.check_parent_write_access(
                    task.parent,
                    actor,
                    "viewer role cannot toggle shared checklist items",
                )?;
            }

            if state.lww_wins(EntityKind::ChecklistItem, cid, FieldKey::Completed, stamp) {
                item.completed = *completed;
            }
            if state.lww_wins(EntityKind::ChecklistItem, cid, FieldKey::UpdatedMeta, stamp) {
                item.updated_at = stamp.timestamp_ms;
            }
            state.workspace.checklist_items.insert(*item_id, item);
            Ok(false)
        }

        DomainAction::DeleteChecklistItem { item_id } => {
            let cid = Uuid::from(*item_id);
            if let Some(existing) = state.tombstones.get_mut(&(EntityKind::ChecklistItem, cid))
                && existing.is_purged()
            {
                if stamp.hlc() > existing.tombstone_hlc {
                    existing.tombstone_hlc = stamp.hlc();
                }
                return Ok(false);
            }
            let item = state
                .workspace
                .checklist_items
                .get(item_id)
                .cloned()
                .ok_or_else(|| not_found_err("checklist_item", item_id))?;
            state.check_not_purged(EntityKind::Task, Uuid::from(item.task_id))?;
            if let Some(task) = state.workspace.tasks.get(&item.task_id) {
                state.check_parent_write_access(
                    task.parent,
                    actor,
                    "viewer role cannot delete shared checklist items",
                )?;
            }
            state.workspace.checklist_items.remove(item_id);
            state
                .workspace
                .order_entries
                .remove(&(OrderContext::Checklist(item.task_id), cid));
            let _ = state.lww_wins(EntityKind::ChecklistItem, cid, FieldKey::Deleted, stamp);
            state.tombstones.insert(
                (EntityKind::ChecklistItem, cid),
                TombstoneRecord {
                    trashed_at: None,
                    purged_at: Some(meta.timestamp_ms),
                    tombstone_hlc: stamp.hlc(),
                },
            );
            Ok(false)
        }

        DomainAction::UpsertTag { .. } | DomainAction::DeleteTag { .. } => {
            state.merge_tag_mutation(action, stamp);
            Ok(false)
        }

        DomainAction::SetItemTags { target, tag_ids } => {
            let deduped = state.projected_tag_ids(tag_ids);
            match *target {
                TagTarget::Task(task_id) => {
                    let tid = Uuid::from(task_id);
                    state.check_not_purged(EntityKind::Task, tid)?;
                    let mut task = state
                        .workspace
                        .tasks
                        .get(&task_id)
                        .cloned()
                        .ok_or_else(|| not_found_err("task", task_id))?;
                    state.check_parent_write_access(
                        task.parent,
                        actor,
                        "viewer role cannot modify shared task tags",
                    )?;
                    if state.lww_wins(EntityKind::Task, tid, FieldKey::TagIds, stamp) {
                        task.tag_ids = deduped;
                    }
                    state.apply_task_updated_meta(&mut task, stamp, actor);
                    state.workspace.tasks.insert(task_id, task);
                }
                TagTarget::Project(project_id) => {
                    let pid = Uuid::from(project_id);
                    state.check_not_purged(EntityKind::Project, pid)?;
                    let mut project = state
                        .workspace
                        .projects
                        .get(&project_id)
                        .cloned()
                        .ok_or_else(|| not_found_err("project", project_id))?;
                    state.check_project_write_access(project_id, actor)?;
                    if state.lww_wins(EntityKind::Project, pid, FieldKey::TagIds, stamp) {
                        project.tag_ids = deduped;
                    }
                    state.apply_project_updated_meta(&mut project, stamp, actor);
                    state.workspace.projects.insert(project_id, project);
                }
                TagTarget::Area(area_id) => {
                    let aid = Uuid::from(area_id);
                    let mut area = state
                        .workspace
                        .areas
                        .get(&area_id)
                        .cloned()
                        .ok_or_else(|| not_found_err("area", area_id))?;
                    state.check_area_write_access(area_id, actor)?;
                    if state.lww_wins(EntityKind::Area, aid, FieldKey::TagIds, stamp) {
                        area.tag_ids = deduped;
                    }
                    if state.lww_wins(EntityKind::Area, aid, FieldKey::UpdatedMeta, stamp) {
                        area.updated_at = stamp.timestamp_ms;
                        area.updated_by = actor;
                    }
                    state.workspace.areas.insert(area_id, area);
                }
            }
            Ok(false)
        }

        DomainAction::ReorderItem {
            context,
            item_id,
            position,
        } => {
            if *context == OrderContext::Tags && state.is_purged(EntityKind::Tag, *item_id) {
                return Ok(false);
            }
            state.check_order_context_access(*context, *item_id, actor)?;
            if let OrderContext::Checklist(task_id) = *context {
                let cid = ChecklistItemId::from_uuid(*item_id);
                let item = state
                    .workspace
                    .checklist_items
                    .get(&cid)
                    .ok_or_else(|| not_found_err("checklist_item", cid))?;
                if item.task_id != task_id {
                    return Err(ApiError::new(
                        "invalid_transition",
                        format!(
                            "checklist item {cid} belongs to task {}, not {task_id}",
                            item.task_id
                        ),
                    ));
                }
            }

            state.apply_order_entry_lww(*context, *item_id, Some(position.clone()), stamp);

            if let OrderContext::PersonalToday(user_id) = *context {
                let task_id = TaskId::from_uuid(*item_id);
                if state.workspace.tasks.contains_key(&task_id) {
                    let pid = plan_entity_uuid(user_id, task_id);
                    let mut plan = state
                        .workspace
                        .user_task_plans
                        .get(&(user_id, task_id))
                        .cloned()
                        .unwrap_or_else(|| UserTaskPlan {
                            user_id,
                            task_id,
                            planning: PlanningBucket::Active,
                            evening_intent: false,
                            today_order: Some(position.clone()),
                            updated_at: meta.timestamp_ms,
                        });
                    if state.lww_wins(EntityKind::UserTaskPlan, pid, FieldKey::TodayOrder, stamp) {
                        plan.today_order = Some(position.clone());
                    }
                    if state.lww_wins(EntityKind::UserTaskPlan, pid, FieldKey::UpdatedMeta, stamp) {
                        plan.updated_at = stamp.timestamp_ms;
                    }
                    state
                        .workspace
                        .user_task_plans
                        .insert((user_id, task_id), plan);
                }
            }
            Ok(false)
        }

        DomainAction::UpsertReminder {
            reminder_id,
            task_id,
            time,
            timezone,
        } => {
            let tid = Uuid::from(*task_id);
            let rid = Uuid::from(*reminder_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;
            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot attach reminder to shared task",
            )?;

            if let Some(existing) = state.workspace.reminders.get(reminder_id) {
                state.check_not_purged(EntityKind::Task, Uuid::from(existing.task_id))?;
                if let Some(existing_task) = state.workspace.tasks.get(&existing.task_id) {
                    state.check_parent_write_access(
                        existing_task.parent,
                        actor,
                        "viewer role cannot modify shared task reminder",
                    )?;
                }
                if existing.task_id != *task_id {
                    return Err(ApiError::new(
                        "invalid_transition",
                        format!(
                            "reminder {reminder_id} already belongs to task {}, cannot reassign to {task_id}",
                            existing.task_id
                        ),
                    ));
                }
            }

            let mut rem = state
                .workspace
                .reminders
                .get(reminder_id)
                .cloned()
                .unwrap_or_else(|| Reminder {
                    id: *reminder_id,
                    task_id: *task_id,
                    time: *time,
                    timezone: timezone.clone(),
                    state: ReminderState::Pending,
                    updated_at: meta.timestamp_ms,
                });
            if state.lww_wins(EntityKind::Reminder, rid, FieldKey::Time, stamp) {
                rem.time = *time;
            }
            if state.lww_wins(EntityKind::Reminder, rid, FieldKey::Timezone, stamp) {
                rem.timezone = timezone.clone();
            }
            if state.lww_wins(EntityKind::Reminder, rid, FieldKey::ReminderState, stamp) {
                rem.state = ReminderState::Pending;
            }
            if state.lww_wins(EntityKind::Reminder, rid, FieldKey::UpdatedMeta, stamp) {
                rem.updated_at = stamp.timestamp_ms;
            }
            state.workspace.reminders.insert(*reminder_id, rem);
            Ok(false)
        }

        DomainAction::DismissReminder { reminder_id } => {
            let rid = Uuid::from(*reminder_id);
            let mut rem = state
                .workspace
                .reminders
                .get(reminder_id)
                .cloned()
                .ok_or_else(|| not_found_err("reminder", reminder_id))?;
            state.check_not_purged(EntityKind::Task, Uuid::from(rem.task_id))?;
            if let Some(task) = state.workspace.tasks.get(&rem.task_id) {
                state.check_parent_write_access(
                    task.parent,
                    actor,
                    "viewer role cannot dismiss shared task reminder",
                )?;
            }

            if state.lww_wins(EntityKind::Reminder, rid, FieldKey::ReminderState, stamp) {
                rem.state = ReminderState::Dismissed {
                    at: meta.timestamp_ms,
                };
            }
            if state.lww_wins(EntityKind::Reminder, rid, FieldKey::UpdatedMeta, stamp) {
                rem.updated_at = stamp.timestamp_ms;
            }
            state.workspace.reminders.insert(*reminder_id, rem);
            Ok(false)
        }

        DomainAction::SnoozeReminder { reminder_id, until } => {
            let rid = Uuid::from(*reminder_id);
            let mut rem = state
                .workspace
                .reminders
                .get(reminder_id)
                .cloned()
                .ok_or_else(|| not_found_err("reminder", reminder_id))?;
            state.check_not_purged(EntityKind::Task, Uuid::from(rem.task_id))?;
            if let Some(task) = state.workspace.tasks.get(&rem.task_id) {
                state.check_parent_write_access(
                    task.parent,
                    actor,
                    "viewer role cannot snooze shared task reminder",
                )?;
            }

            if state.lww_wins(EntityKind::Reminder, rid, FieldKey::ReminderState, stamp) {
                rem.state = ReminderState::Snoozed { until: *until };
            }
            if state.lww_wins(EntityKind::Reminder, rid, FieldKey::UpdatedMeta, stamp) {
                rem.updated_at = stamp.timestamp_ms;
            }
            state.workspace.reminders.insert(*reminder_id, rem);
            Ok(false)
        }

        DomainAction::UpsertRepeatTemplate {
            template_id,
            target_kind,
            title,
            notes,
            parent,
            mode,
            cadence,
            deadline_offset_days,
            reminder_time,
            end_date,
        } => {
            let id = Uuid::from(*template_id);
            state.validate_parent_exists(*parent)?;
            state.check_parent_write_access(
                *parent,
                actor,
                "viewer role cannot modify repeat template in shared container",
            )?;
            let trimmed = title.trim();
            if trimmed.is_empty() {
                return Err(ApiError::new(
                    "invalid_input",
                    "repeat template title must not be empty",
                ));
            }

            if let Some(existing) = state.workspace.repeat_templates.get(template_id) {
                state.check_parent_write_access(
                    existing.parent,
                    actor,
                    "viewer role cannot modify repeat template in shared container",
                )?;
            }

            let mut tpl = state
                .workspace
                .repeat_templates
                .get(template_id)
                .cloned()
                .unwrap_or_else(|| RepeatTemplate {
                    id: *template_id,
                    target_kind: *target_kind,
                    title: trimmed.to_string(),
                    notes: notes.clone(),
                    parent: *parent,
                    mode: *mode,
                    cadence: cadence.clone(),
                    deadline_offset_days: *deadline_offset_days,
                    reminder_time: *reminder_time,
                    end_date: *end_date,
                    paused: false,
                    stopped_at: None,
                    created_by: actor,
                    updated_at: meta.timestamp_ms,
                });

            if state.lww_wins(EntityKind::RepeatTemplate, id, FieldKey::TargetKind, stamp) {
                tpl.target_kind = *target_kind;
            }
            if state.lww_wins(EntityKind::RepeatTemplate, id, FieldKey::Title, stamp) {
                tpl.title = trimmed.to_string();
            }
            if state.lww_wins(EntityKind::RepeatTemplate, id, FieldKey::Notes, stamp) {
                tpl.notes = notes.clone();
            }
            if state.lww_wins(EntityKind::RepeatTemplate, id, FieldKey::Parent, stamp) {
                tpl.parent = *parent;
            }
            if state.lww_wins(EntityKind::RepeatTemplate, id, FieldKey::Mode, stamp) {
                tpl.mode = *mode;
            }
            if state.lww_wins(EntityKind::RepeatTemplate, id, FieldKey::Cadence, stamp) {
                tpl.cadence = cadence.clone();
            }
            if state.lww_wins(
                EntityKind::RepeatTemplate,
                id,
                FieldKey::DeadlineOffsetDays,
                stamp,
            ) {
                tpl.deadline_offset_days = *deadline_offset_days;
            }
            if state.lww_wins(
                EntityKind::RepeatTemplate,
                id,
                FieldKey::ReminderTime,
                stamp,
            ) {
                tpl.reminder_time = *reminder_time;
            }
            if state.lww_wins(EntityKind::RepeatTemplate, id, FieldKey::EndDate, stamp) {
                tpl.end_date = *end_date;
            }
            if state.lww_min_wins(EntityKind::RepeatTemplate, id, FieldKey::CreatedMeta, stamp) {
                tpl.created_by = actor;
            }
            if state.lww_wins(EntityKind::RepeatTemplate, id, FieldKey::UpdatedMeta, stamp) {
                tpl.updated_at = stamp.timestamp_ms;
            }
            state.workspace.repeat_templates.insert(*template_id, tpl);
            Ok(false)
        }

        DomainAction::PauseRepeatTemplate {
            template_id,
            paused,
        } => {
            let id = Uuid::from(*template_id);
            let mut tpl = state
                .workspace
                .repeat_templates
                .get(template_id)
                .cloned()
                .ok_or_else(|| not_found_err("repeat_template", template_id))?;
            state.check_parent_write_access(
                tpl.parent,
                actor,
                "viewer role cannot pause shared repeat template",
            )?;

            if state.lww_wins(EntityKind::RepeatTemplate, id, FieldKey::Paused, stamp) {
                tpl.paused = *paused;
            }
            if state.lww_wins(EntityKind::RepeatTemplate, id, FieldKey::UpdatedMeta, stamp) {
                tpl.updated_at = stamp.timestamp_ms;
            }
            state.workspace.repeat_templates.insert(*template_id, tpl);
            Ok(false)
        }

        DomainAction::StopRepeatTemplate { template_id } => {
            let id = Uuid::from(*template_id);
            let mut tpl = state
                .workspace
                .repeat_templates
                .get(template_id)
                .cloned()
                .ok_or_else(|| not_found_err("repeat_template", template_id))?;
            state.check_parent_write_access(
                tpl.parent,
                actor,
                "viewer role cannot stop shared repeat template",
            )?;

            if state.lww_wins(EntityKind::RepeatTemplate, id, FieldKey::StoppedAt, stamp) {
                tpl.stopped_at = Some(meta.timestamp_ms);
            }
            if state.lww_wins(EntityKind::RepeatTemplate, id, FieldKey::UpdatedMeta, stamp) {
                tpl.updated_at = stamp.timestamp_ms;
            }
            state.workspace.repeat_templates.insert(*template_id, tpl);
            Ok(false)
        }

        DomainAction::UpsertExternalRef {
            external_ref_id,
            task_id,
            provider,
            external_id,
            external_url,
            remote_status,
            sync_mode,
        } => {
            let tid = Uuid::from(*task_id);
            let eid = Uuid::from(*external_ref_id);
            state.check_not_purged(EntityKind::Task, tid)?;
            let task = state
                .workspace
                .tasks
                .get(task_id)
                .cloned()
                .ok_or_else(|| not_found_err("task", task_id))?;
            state.check_parent_write_access(
                task.parent,
                actor,
                "viewer role cannot attach external ref to shared task",
            )?;

            if let Some(existing) = state.workspace.external_refs.get(external_ref_id) {
                state.check_not_purged(EntityKind::Task, Uuid::from(existing.task_id))?;
                if let Some(existing_task) = state.workspace.tasks.get(&existing.task_id) {
                    state.check_parent_write_access(
                        existing_task.parent,
                        actor,
                        "viewer role cannot modify shared task external ref",
                    )?;
                }
                if existing.task_id != *task_id {
                    return Err(ApiError::new(
                        "invalid_transition",
                        format!(
                            "external ref {external_ref_id} already belongs to task {}, cannot reassign to {task_id}",
                            existing.task_id
                        ),
                    ));
                }
            }

            let mut ext = state
                .workspace
                .external_refs
                .get(external_ref_id)
                .cloned()
                .unwrap_or_else(|| ExternalRef {
                    id: *external_ref_id,
                    task_id: *task_id,
                    provider: provider.clone(),
                    external_id: external_id.clone(),
                    external_url: external_url.clone(),
                    remote_status: remote_status.clone(),
                    sync_mode: *sync_mode,
                    last_synced_at: Some(meta.timestamp_ms),
                });
            if state.lww_wins(EntityKind::ExternalRef, eid, FieldKey::Provider, stamp) {
                ext.provider = provider.clone();
            }
            if state.lww_wins(EntityKind::ExternalRef, eid, FieldKey::ExternalId, stamp) {
                ext.external_id = external_id.clone();
            }
            if state.lww_wins(EntityKind::ExternalRef, eid, FieldKey::ExternalUrl, stamp) {
                ext.external_url = external_url.clone();
            }
            if state.lww_wins(EntityKind::ExternalRef, eid, FieldKey::RemoteStatus, stamp) {
                ext.remote_status = remote_status.clone();
            }
            if state.lww_wins(EntityKind::ExternalRef, eid, FieldKey::SyncMode, stamp) {
                ext.sync_mode = *sync_mode;
            }
            if state.lww_wins(EntityKind::ExternalRef, eid, FieldKey::LastSyncedAt, stamp) {
                ext.last_synced_at = Some(meta.timestamp_ms);
            }
            state.workspace.external_refs.insert(*external_ref_id, ext);
            Ok(false)
        }
    }
}

/// Derives a deterministic composite UUID for keying [`UserTaskPlan`] clocks.
#[must_use]
pub fn plan_entity_uuid(user_id: UserId, task_id: TaskId) -> Uuid {
    let mut bytes = [0u8; 36];
    bytes[0..4].copy_from_slice(b"plan");
    bytes[4..20].copy_from_slice(user_id.as_uuid().as_bytes());
    bytes[20..36].copy_from_slice(task_id.as_uuid().as_bytes());
    Uuid::new_v5(&OPENDING_SYNC_NAMESPACE, &bytes)
}

/// Derives a deterministic composite UUID for keying [`OrderEntry`] clocks.
#[must_use]
pub fn order_entity_uuid(context: OrderContext, item_id: Uuid) -> Uuid {
    let mut bytes = [0u8; 37];
    bytes[0..4].copy_from_slice(b"ordr");
    match context {
        OrderContext::Inbox => {
            bytes[4] = 1;
        }
        OrderContext::Area(aid) => {
            bytes[4] = 2;
            bytes[5..21].copy_from_slice(aid.as_uuid().as_bytes());
        }
        OrderContext::Project(pid) => {
            bytes[4] = 3;
            bytes[5..21].copy_from_slice(pid.as_uuid().as_bytes());
        }
        OrderContext::Heading(hid) => {
            bytes[4] = 4;
            bytes[5..21].copy_from_slice(hid.as_uuid().as_bytes());
        }
        OrderContext::Checklist(tid) => {
            bytes[4] = 5;
            bytes[5..21].copy_from_slice(tid.as_uuid().as_bytes());
        }
        OrderContext::Tags => {
            bytes[4] = 6;
        }
        OrderContext::PersonalToday(uid) => {
            bytes[4] = 7;
            bytes[5..21].copy_from_slice(uid.as_uuid().as_bytes());
        }
    }
    bytes[21..37].copy_from_slice(item_id.as_bytes());
    Uuid::new_v5(&OPENDING_SYNC_NAMESPACE, &bytes)
}

fn max_role(current: Option<ShareRole>, candidate: ShareRole) -> ShareRole {
    match (current, candidate) {
        (Some(ShareRole::Owner), _) | (_, ShareRole::Owner) => ShareRole::Owner,
        (Some(ShareRole::Editor), _) | (_, ShareRole::Editor) => ShareRole::Editor,
        _ => ShareRole::Viewer,
    }
}

fn rejected(op_id: OpId, error: ApiError) -> OpApplyResult {
    OpApplyResult {
        op_id,
        server_seq: 0,
        status: PushOpStatus::Rejected,
        error: Some(error),
        note_had_conflict: false,
    }
}

fn not_found_err(entity: &str, id: impl std::fmt::Display) -> ApiError {
    ApiError::new("not_found", format!("{entity} not found: {id}"))
}

fn domain_error_to_api_error(err: DomainError) -> ApiError {
    match err {
        DomainError::PermissionDenied(msg) => ApiError::new("permission_denied", msg),
        DomainError::InvalidTransition(msg) => ApiError::new("invalid_transition", msg),
        DomainError::NotFound { entity, id } => not_found_err(entity, id),
        DomainError::InvalidInput(msg)
        | DomainError::InvalidDateFormat(msg)
        | DomainError::InvalidTimeFormat(msg)
        | DomainError::InvalidTimezone(msg)
        | DomainError::InvalidId(msg) => ApiError::new("invalid_input", msg),
        other => ApiError::new("invalid_input", other.to_string()),
    }
}

fn apply_field_patch<T>(target: &mut Option<T>, patch: FieldPatch<T>) {
    match patch {
        FieldPatch::Unchanged => {}
        FieldPatch::Set(v) => *target = Some(v),
        FieldPatch::Clear => *target = None,
    }
}

fn dedup_preserve_order<T: Copy + Eq + std::hash::Hash>(items: &[T]) -> Vec<T> {
    let mut seen = HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());
    for &item in items {
        if seen.insert(item) {
            out.push(item);
        }
    }
    out
}

fn ordered_checklist_items_sync(state: &WorkspaceState, task_id: TaskId) -> Vec<ChecklistItem> {
    let mut items: Vec<ChecklistItem> = state
        .checklist_items
        .values()
        .filter(|c| c.task_id == task_id)
        .cloned()
        .collect();
    items.sort_by(|a, b| {
        let pos_a = state
            .order_entries
            .get(&(OrderContext::Checklist(task_id), Uuid::from(a.id)))
            .map(|e| e.position.as_str());
        let pos_b = state
            .order_entries
            .get(&(OrderContext::Checklist(task_id), Uuid::from(b.id)))
            .map(|e| e.position.as_str());
        match (pos_a, pos_b) {
            (Some(pa), Some(pb)) => pa.cmp(pb),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
        .then_with(|| a.created_at.cmp(&b.created_at))
        .then_with(|| a.id.cmp(&b.id))
    });
    items
}
