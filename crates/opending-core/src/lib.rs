//! Shared pure-Rust domain model, date-only calendar primitives, command enum,
//! and storage port abstractions for OpenDing.

pub mod action;
pub mod calendar;
pub mod error;
pub mod import_export;
pub mod model;
pub mod order;
pub mod parser;
pub mod ports;
pub mod query;
pub mod reducer;
pub mod repeat;
pub mod search;
pub mod sync;
pub mod tags;
pub mod wire;

#[cfg(any(test, feature = "test-utils"))]
pub mod testing;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use action::{
    ActionMetadata, ActorCapabilities, DomainAction, FieldPatch, OpLogEntry, PurgeTarget, TagTarget,
};
pub use calendar::{
    CalendarDate, IanaTz, LocalWallTime, OPENDING_OCCURRENCE_NAMESPACE, Weekday, days_in_month,
    deterministic_occurrence_uuid, is_leap_year, last_weekday_of_month, nth_weekday_of_month,
};
pub use error::DomainError;
pub use model::{
    ActorId, ActorType, Area, AreaId, ChecklistItem, ChecklistItemId, ExternalRef, ExternalRefId,
    ExternalSyncMode, Heading, HeadingId, LifecycleState, MonthlyDayRule, OccurrenceMeta, OpId,
    OrderContext, OrderEntry, OrderKey, PlanningBucket, ProcessingState, Project, ProjectId,
    Reminder, ReminderId, ReminderState, RepeatCadence, RepeatMode, RepeatTargetKind,
    RepeatTemplate, RepeatTemplateId, ShareGrant, ShareRole, ShareScope, Snapshot, Tag, TagId,
    Task, TaskId, TaskParent, Timestamp, UserId, UserTaskPlan,
};
pub use order::{
    DEFAULT_REBALANCE_THRESHOLD, needs_rebalance, rebalance_keys, rebalance_order_entries,
};
pub use ports::{StoragePort, StorageTransaction};
pub use query::{
    ViewKind, ViewQuery, ViewResult, WorkspaceSummary, evaluate_view, evaluate_view_from_snapshot,
    inspect_workspace, midnight_rollover_check, workspace_state_from_snapshot,
};
pub use reducer::{
    ActionContext, ActionEffect, LoggingPolicy, OpPatch, StateMutation, UndoPatch, WorkspaceState,
    apply_action, apply_action_with_context, apply_op_patch, apply_undo,
};
pub use search::{
    BuiltInView, CommandPaletteTab, MatchSource, SearchHit, SearchHitKind, SearchQuery,
    SearchResults, continue_search, quick_find, search,
};
pub use sync::{
    CONFLICT_END_MARKER, CONFLICT_SEPARATOR_MARKER, CONFLICT_START_MARKER, DEFAULT_MAX_DRIFT_MS,
    DEFAULT_TOMBSTONE_RETENTION_DAYS, EntityKind, FieldKey, FieldStamp, HlcClock, HlcError,
    HlcTimestamp, MS_PER_DAY, NoteMergeResult, NoteMergeState, OpApplyResult, SyncApplyContext,
    SyncState, TombstoneRecord, apply_remote_op, apply_remote_ops, compare_order_entries,
    merge_notes_3way, note_hash, note_hash_hex, order_entity_uuid, plan_entity_uuid,
};

/// Bootstrap error type preserved for compatibility with M0-1 stubs.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CoreError {
    /// Placeholder error variant for invalid input during bootstrap.
    #[error("invalid input: {0}")]
    InvalidInput(String),
}

/// Basic runtime metadata exposed by `opending-core`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreInfo {
    /// Crate version string.
    pub version: String,
}

/// Returns the crate version of `opending-core`.
#[must_use]
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Returns structured crate metadata for `opending-core`.
#[must_use]
pub fn info() -> CoreInfo {
    CoreInfo {
        version: version().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use uuid::Uuid;

    use super::*;

    #[test]
    fn version_and_core_error_preserved() {
        assert!(!version().is_empty());
        assert_eq!(info().version, version());
        let err = CoreError::InvalidInput("empty title".to_string());
        assert_eq!(err.to_string(), "invalid input: empty title");
    }

    #[test]
    fn strongly_typed_ids_and_primitives_roundtrip() {
        let task_id = TaskId::new();
        assert_eq!(TaskId::from_str(&task_id.to_string()).unwrap(), task_id);
        assert_eq!(
            serde_json::from_str::<TaskId>(&serde_json::to_string(&task_id).unwrap()).unwrap(),
            task_id
        );
        assert_eq!(
            task_id.as_uuid().get_version(),
            Some(uuid::Version::SortRand)
        );

        let ts = Timestamp::from_millis(1_764_201_600_000);
        assert_eq!(serde_json::to_string(&ts).unwrap(), "1764201600000");
        assert_eq!(
            serde_json::from_str::<Timestamp>("1764201600000").unwrap(),
            ts
        );

        let key = OrderKey::new("a0V").unwrap();
        assert_eq!(key.as_str(), "a0V");
        assert!(OrderKey::new("").is_err());
        assert!(serde_json::from_str::<OrderKey>("\"\"").is_err());
        assert_eq!(
            serde_json::from_str::<OrderKey>(&serde_json::to_string(&key).unwrap()).unwrap(),
            key
        );
    }

    #[test]
    fn all_entities_and_snapshot_serde_roundtrip() {
        let now = Timestamp::from_millis(1_764_201_600_000);
        let today = CalendarDate::new(2026, 11, 27).unwrap();
        let deadline = CalendarDate::new(2026, 12, 15).unwrap();
        let user_id = UserId::new();
        let area_id = AreaId::new();
        let project_id = ProjectId::new();
        let heading_id = HeadingId::new();
        let tag_id = TagId::new();
        let template_id = RepeatTemplateId::new();
        let task_id = deterministic_occurrence_uuid(template_id, today);

        let area = Area {
            id: area_id,
            name: "Product".to_string(),
            tag_ids: vec![tag_id],
            created_by: user_id,
            updated_by: user_id,
            created_at: now,
            updated_at: now,
        };

        let project = Project {
            id: project_id,
            title: "OpenDing v1".to_string(),
            notes: "Shared pure-Rust core".to_string(),
            area_id: Some(area_id),
            planning: PlanningBucket::Scheduled(today),
            deadline: Some(deadline),
            evening_intent: false,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            tag_ids: vec![tag_id],
            created_by: user_id,
            updated_by: user_id,
            created_at: now,
            updated_at: now,
        };

        let heading = Heading {
            id: heading_id,
            project_id,
            title: "M0 Foundation".to_string(),
            archived_at: None,
            trashed_at: None,
            created_at: now,
            updated_at: now,
        };

        let task = Task {
            id: task_id,
            title: "Implement opending-core".to_string(),
            notes: "See ADR 0001 and ADR 0003".to_string(),
            processing: ProcessingState::Processed,
            parent: Some(TaskParent::Project {
                project_id,
                heading_id: Some(heading_id),
            }),
            deadline: Some(deadline),
            effort_minutes: Some(90),
            lifecycle: LifecycleState::Completed { at: now },
            logged_at: Some(now),
            trashed_at: None,
            assignee_id: Some(user_id),
            created_by: user_id,
            updated_by: user_id,
            completed_by: Some(user_id),
            repeat_occurrence: Some(OccurrenceMeta {
                template_id,
                occurrence_date: today,
            }),
            source_url: Some("https://github.com/munim/OpenDing/issues/2".to_string()),
            tag_ids: vec![tag_id],
            created_at: now,
            updated_at: now,
        };

        let plan = UserTaskPlan {
            user_id,
            task_id,
            planning: PlanningBucket::Scheduled(today),
            evening_intent: true,
            today_order: Some(OrderKey::new("a0").unwrap()),
            updated_at: now,
        };
        assert!(plan.validate(today).is_ok());
        assert!(plan.validate(today.add_days(1).unwrap()).is_err());

        let checklist_item = ChecklistItem {
            id: ChecklistItemId::new(),
            task_id,
            text: "Add serde roundtrip tests".to_string(),
            completed: true,
            created_at: now,
            updated_at: now,
        };

        let tag = Tag {
            id: tag_id,
            name: "Core".to_string(),
            parent_id: None,
            shortcut_slot: Some(1),
            created_at: now,
            updated_at: now,
        };

        let reminder = Reminder {
            id: ReminderId::new(),
            task_id,
            time: LocalWallTime::new(9, 30).unwrap(),
            timezone: IanaTz::new("America/Los_Angeles").unwrap(),
            state: ReminderState::Snoozed {
                until: Timestamp::from_millis(1_764_205_200_000),
            },
            updated_at: now,
        };

        let repeat_template = RepeatTemplate {
            id: template_id,
            target_kind: RepeatTargetKind::Task,
            title: "Monthly audit".to_string(),
            notes: "Check metrics".to_string(),
            parent: Some(TaskParent::Area(area_id)),
            mode: RepeatMode::FixedSchedule,
            cadence: RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::LastWeekday {
                    weekday: Weekday::Fri,
                },
            },
            deadline_offset_days: Some(3),
            reminder_time: Some(LocalWallTime::new(10, 0).unwrap()),
            end_date: Some(deadline),
            paused: false,
            stopped_at: None,
            created_by: user_id,
            updated_at: now,
        };

        let order_entry = OrderEntry {
            context: OrderContext::PersonalToday(user_id),
            item_id: Uuid::from(task_id),
            position: OrderKey::new("a0").unwrap(),
            updated_at: now,
        };

        let external_ref = ExternalRef {
            id: ExternalRefId::new(),
            task_id,
            provider: "github".to_string(),
            external_id: "munim/OpenDing#2".to_string(),
            external_url: "https://github.com/munim/OpenDing/issues/2".to_string(),
            remote_status: Some("in_progress".to_string()),
            sync_mode: ExternalSyncMode::TwoWayComplete,
            last_synced_at: Some(now),
        };

        let share_grant = ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id,
            role: ShareRole::Owner,
            granted_by: user_id,
            created_at: now,
            updated_at: now,
        };

        let snapshot = Snapshot {
            tasks: vec![task],
            user_task_plans: vec![plan],
            projects: vec![project],
            areas: vec![area],
            headings: vec![heading],
            checklist_items: vec![checklist_item],
            tags: vec![tag],
            reminders: vec![reminder],
            repeat_templates: vec![repeat_template],
            order_entries: vec![order_entry],
            external_refs: vec![external_ref],
            share_grants: vec![share_grant],
        };

        let json = serde_json::to_string_pretty(&snapshot).unwrap();
        let decoded: Snapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, snapshot);
    }
}
