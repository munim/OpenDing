//! Sync wire protocol DTOs and typed domain conformance vector schemas.
//!
//! All types in this module are pure Rust and WASM-compatible so that desktop,
//! web/WASM, CLI, and server crates share identical JSON wire contracts.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::action::DomainAction;
use crate::calendar::CalendarDate;
use crate::model::{
    ActorId, ActorType, OpId, OrderEntry, ProjectId, RepeatTemplate, ShareRole, Snapshot, TagId,
    TaskId, Timestamp, UserId, UserTaskPlan,
};
use crate::sync::FieldStamp;

/// Current OpenDing sync & wire protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

/// Owner-scoped tag merge state from a sync snapshot, at its `latest_seq`.
///
/// Presence as `tag_sync` advertises support for submitting `DeleteTag`;
/// absent metadata does not. This does not change v1 pull or live events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagSyncMetadata {
    /// Authenticated owner of every tag key in these maps.
    pub owner_id: UserId,
    /// Persisted `Deleted` stamps. Each yields a permanent tag tombstone with
    /// `purged_at = stamp.timestamp_ms` and `tombstone_hlc = stamp.hlc()`.
    pub deletion_clocks: BTreeMap<TagId, FieldStamp>,
    /// Persisted `ParentId` stamps for owned live and deleted tags.
    pub parent_clocks: BTreeMap<TagId, FieldStamp>,
    /// Sparse declared parents for deleted and projected live tags. A key
    /// with a null value declares a root; a missing key has no override.
    pub parent_sources: BTreeMap<TagId, Option<TagId>>,
}

/// Structured API and sync rejection error payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    /// Stable machine-readable error code (e.g. `"permission_denied"`, `"tombstone_conflict"`).
    pub code: String,
    /// Human-readable error summary.
    pub message: String,
    /// Optional structured diagnostic details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

impl ApiError {
    /// Creates an [`ApiError`] without extra diagnostic details.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    /// Creates an [`ApiError`] with structured diagnostic details.
    #[must_use]
    pub fn with_details(
        code: impl Into<String>,
        message: impl Into<String>,
        details: serde_json::Value,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details: Some(details),
        }
    }
}

/// Wire envelope wrapping a single idempotent [`DomainAction`] operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpEnvelope {
    /// Wire protocol version (`PROTOCOL_VERSION`).
    pub protocol_version: u32,
    /// Globally unique idempotency key (UUIDv7) for deduplicating retries.
    pub op_id: OpId,
    /// Identifier of the actor initiating the operation.
    pub actor_id: ActorId,
    /// Classification of the actor (`human`, `agent`, or `integration`).
    pub actor_type: ActorType,
    /// Client wall-clock / HLC timestamp in UTC epoch milliseconds.
    pub timestamp_ms: Timestamp,
    /// Monotonic per-device client sequence number.
    pub client_seq: u64,
    /// Domain mutation payload.
    pub action: DomainAction,
}

/// Server-sequenced operation record returned during pull pagination and live deltas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerOpRecord {
    /// Monotonic server-assigned global cursor sequence number.
    pub server_seq: u64,
    /// Server ingestion timestamp in UTC epoch milliseconds.
    pub received_at_ms: Timestamp,
    /// Original client operation envelope.
    pub envelope: OpEnvelope,
}

/// Per-operation outcome returned in [`SyncPushAck`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushOpStatus {
    /// Operation was accepted and committed at `server_seq`.
    Applied,
    /// Operation `op_id` was already processed previously (idempotent retry).
    Duplicate,
    /// Operation was rejected due to validation, authorization, or tombstone conflict.
    Rejected,
}

/// Client-to-server batch push request (`/api/v1/sync/push`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPushRequest {
    /// Wire protocol version (`PROTOCOL_VERSION`).
    pub protocol_version: u32,
    /// Stable client device identifier.
    pub device_id: String,
    /// Ordered batch of pending operations to apply.
    pub ops: Vec<OpEnvelope>,
}

/// Server acknowledgement for a single pushed operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPushAck {
    /// Echoed idempotency key from [`OpEnvelope::op_id`].
    pub op_id: OpId,
    /// Assigned server cursor sequence (`0` when rejected before sequencing).
    pub server_seq: u64,
    /// Application outcome (`applied`, `duplicate`, or `rejected`).
    pub status: PushOpStatus,
    /// Structured error when `status == PushOpStatus::Rejected`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
}

/// Server-to-client response for `/api/v1/sync/push`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPushResponse {
    /// Wire protocol version (`PROTOCOL_VERSION`).
    pub protocol_version: u32,
    /// Per-operation acknowledgements matching pushed operations.
    pub acks: Vec<SyncPushAck>,
    /// Latest server cursor after processing the batch.
    pub server_cursor: u64,
    /// Authoritative server wall-clock time in UTC epoch milliseconds.
    pub server_time_ms: Timestamp,
}

/// Client-to-server cursor pull request (`/api/v1/sync/pull`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPullRequest {
    /// Wire protocol version (`PROTOCOL_VERSION`).
    pub protocol_version: u32,
    /// Exclusive lower-bound server cursor (`0` for initial hydration).
    pub cursor: u64,
    /// Maximum number of operation records to return in this page.
    pub limit: u32,
}

/// Server-to-client paginated delta response (`/api/v1/sync/pull`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPullResponse {
    /// Wire protocol version (`PROTOCOL_VERSION`).
    pub protocol_version: u32,
    /// Sequenced operation records strictly after the requested cursor.
    pub ops: Vec<ServerOpRecord>,
    /// Cursor to pass on the next pull request.
    pub next_cursor: u64,
    /// Whether additional operations remain beyond `next_cursor`.
    pub has_more: bool,
    /// Authoritative server wall-clock time in UTC epoch milliseconds.
    pub server_time_ms: Timestamp,
}

/// Tagged live delta frame streamed over WebSocket or Server-Sent Events (`/api/v1/sync/events`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveDeltaEvent {
    /// Initial handshake frame advertising server cursor position.
    Hello {
        /// Wire protocol version (`PROTOCOL_VERSION`).
        protocol_version: u32,
        /// Current authoritative server cursor.
        server_cursor: u64,
    },
    /// Real-time batch of committed operations.
    OpBatch {
        /// Wire protocol version (`PROTOCOL_VERSION`).
        protocol_version: u32,
        /// Ordered operation records.
        ops: Vec<ServerOpRecord>,
        /// Cursor after applying `ops`.
        cursor: u64,
    },
    /// Periodic keep-alive frame with server timestamp.
    Heartbeat {
        /// Wire protocol version (`PROTOCOL_VERSION`).
        protocol_version: u32,
        /// Authoritative server wall-clock time in UTC epoch milliseconds.
        server_time_ms: Timestamp,
    },
    /// Instructs the client to perform a full snapshot/pull resynchronization.
    ResyncRequired {
        /// Wire protocol version (`PROTOCOL_VERSION`).
        protocol_version: u32,
        /// Reason code or description (e.g. `"cursor_compacted"`).
        reason: String,
    },
    /// Stream-level protocol or authorization error frame.
    Error {
        /// Wire protocol version (`PROTOCOL_VERSION`).
        protocol_version: u32,
        /// Structured error payload.
        error: ApiError,
    },
}

impl LiveDeltaEvent {
    /// Returns the `protocol_version` carried by this live delta frame.
    #[must_use]
    pub const fn protocol_version(&self) -> u32 {
        match self {
            Self::Hello {
                protocol_version, ..
            }
            | Self::OpBatch {
                protocol_version, ..
            }
            | Self::Heartbeat {
                protocol_version, ..
            }
            | Self::ResyncRequired {
                protocol_version, ..
            }
            | Self::Error {
                protocol_version, ..
            } => *protocol_version,
        }
    }
}

// ============================================================================
// Typed Conformance Vector Schema Structs (`contracts/vectors/*.json`)
// ============================================================================

/// Generic container for a JSON domain conformance vector suite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConformanceSuite<I, E> {
    /// Wire protocol version (`PROTOCOL_VERSION`).
    pub protocol_version: u32,
    /// Stable suite identifier (e.g. `"01-list-visibility"`).
    pub suite_id: String,
    /// Human-readable suite title.
    pub title: String,
    /// Scope and invariant summary for this suite.
    pub description: String,
    /// Ordered conformance test cases.
    pub cases: Vec<VectorCase<I, E>>,
}

/// Individual conformance vector test case with strongly typed `input` and `expected`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VectorCase<I, E> {
    /// Stable case identifier.
    pub id: String,
    /// Short case name.
    pub name: String,
    /// Normative behavior description.
    pub description: String,
    /// Typed fixture input.
    pub input: I,
    /// Typed expected outcome.
    pub expected: E,
}

/// Non-blocking calendar consistency warning (e.g., `start_after_deadline`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DateWarning {
    /// Task triggering the non-blocking warning.
    pub task_id: TaskId,
    /// Warning code (e.g. `"start_after_deadline"`).
    pub code: String,
    /// Scheduled start date.
    pub start_date: CalendarDate,
    /// Task deadline date.
    pub deadline: CalendarDate,
}

/// Input fixture for Suite 01 (`01-list-visibility.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListVisibilityInput {
    /// Current local calendar date at initial evaluation.
    pub today: CalendarDate,
    /// User evaluating personal smart views.
    pub viewer_user_id: UserId,
    /// Initial workspace snapshot.
    pub initial_state: Snapshot,
    /// Optional sequence of domain operations applied before asserting views.
    #[serde(default)]
    pub actions: Vec<OpEnvelope>,
    /// Optional midnight rollover target date evaluated after `actions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollover_to_date: Option<CalendarDate>,
}

/// Expected smart-list membership and side effects for Suite 01.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListVisibilityExpected {
    /// Task IDs visible in Inbox.
    pub inbox: Vec<TaskId>,
    /// Task IDs visible in Today.
    pub today: Vec<TaskId>,
    /// Task IDs visible in the "This Evening" section of Today.
    pub this_evening: Vec<TaskId>,
    /// Task IDs visible in Anytime.
    pub anytime: Vec<TaskId>,
    /// Task IDs visible in Upcoming.
    pub upcoming: Vec<TaskId>,
    /// Task IDs visible in Someday.
    pub someday: Vec<TaskId>,
    /// Subset of `anytime` tasks displaying Today's yellow star indicator.
    #[serde(default)]
    pub yellow_star_in_anytime: Vec<TaskId>,
    /// Permitted non-blocking date warnings (e.g., `start > deadline`).
    #[serde(default)]
    pub non_blocking_warnings: Vec<DateWarning>,
    /// Expected post-action / post-rollover `UserTaskPlan` records.
    #[serde(default)]
    pub expected_plans: Vec<UserTaskPlan>,
}

/// Search mode distinguishing Quick Find from Deep Search (`Continue Search`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    /// Matches titles, lists/projects, and tag names only (excludes notes, checklists, Logbook).
    QuickFind,
    /// Deep search ("Continue Search") covering notes, checklist items, and optionally Logbook.
    DeepSearch,
}

/// Input fixture for Suite 02 (`02-tags-and-search.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagsAndSearchInput {
    /// Reference local calendar date.
    pub today: CalendarDate,
    /// Workspace snapshot containing tags, areas, projects, tasks, and checklists.
    pub state: Snapshot,
    /// Multi-tag AND filter (each tag expands hierarchically to include descendants).
    #[serde(default)]
    pub tag_filter_ids: Vec<TagId>,
    /// Optional free-text search query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_text: Option<String>,
    /// Search scope (`quick_find` vs `deep_search`).
    pub search_mode: SearchMode,
    /// Whether archived Logbook items are included in the query.
    pub include_logbook: bool,
}

/// Direct vs inherited effective tag breakdown for a single task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEffectiveTags {
    /// Evaluated task identifier.
    pub task_id: TaskId,
    /// Tags attached directly to the task.
    pub direct_tag_ids: Vec<TagId>,
    /// Tags inherited from ancestor Project and/or Area.
    pub inherited_tag_ids: Vec<TagId>,
    /// Union of direct and inherited tags.
    pub effective_tag_ids: Vec<TagId>,
}

/// Expected tag expansion and search results for Suite 02.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagsAndSearchExpected {
    /// For each requested filter tag, its hierarchically expanded tag ID set.
    #[serde(default)]
    pub expanded_tag_groups: Vec<Vec<TagId>>,
    /// Direct vs inherited tag assertions for relevant tasks.
    #[serde(default)]
    pub effective_tags_by_task: Vec<TaskEffectiveTags>,
    /// Matched task identifiers.
    pub matched_task_ids: Vec<TaskId>,
    /// Matched project identifiers.
    #[serde(default)]
    pub matched_project_ids: Vec<ProjectId>,
    /// Matched tag identifiers.
    #[serde(default)]
    pub matched_tag_ids: Vec<TagId>,
}

/// Completion event driving `AfterCompletion` or `FixedSchedule` recurrence evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletionEvent {
    /// Occurrence date of the task being completed.
    pub occurrence_date: CalendarDate,
    /// Local calendar date when completion occurred.
    pub completed_on: CalendarDate,
    /// User completing the occurrence.
    pub completed_by: UserId,
    /// Corresponding `CompleteTask` operation envelope.
    pub action: OpEnvelope,
}

/// Input fixture for Suite 03 (`03-recurrence.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecurrenceInput {
    /// Repeat template under test.
    pub template: RepeatTemplate,
    /// First occurrence anchor date.
    pub anchor_date: CalendarDate,
    /// Evaluation horizon date (inclusive).
    pub evaluate_through: CalendarDate,
    /// Recorded completions during the evaluation window.
    #[serde(default)]
    pub completions: Vec<CompletionEvent>,
}

/// Single expected materialized occurrence for Suite 03.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectedOccurrence {
    /// Deterministic UUIDv5 matching `deterministic_occurrence_uuid(template.id, occurrence_date)`.
    pub task_id: TaskId,
    /// Canonical occurrence date key.
    pub occurrence_date: CalendarDate,
    /// Scheduled start date assigned to the materialized task.
    pub start_date: CalendarDate,
    /// Optional computed deadline (`occurrence_date + deadline_offset_days`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<CalendarDate>,
    /// Local date on which the occurrence first enters Today.
    pub visible_in_today_on: CalendarDate,
}

/// Expected recurrence materialization sequence for Suite 03.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecurrenceExpected {
    /// Ordered materialized occurrences within the evaluation window.
    pub occurrences: Vec<ExpectedOccurrence>,
    /// Whether generation halted after `template.end_date`.
    pub stopped_after_end_date: bool,
}

/// Expected per-user Today isolation view for Suite 04 (`04-sync-and-sharing.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserTodayView {
    /// Collaborator user identifier.
    pub user_id: UserId,
    /// Collaborator's granted role on the shared container.
    pub role: ShareRole,
    /// Tasks appearing in this user's Today view.
    pub today_task_ids: Vec<TaskId>,
    /// Tasks appearing in this user's "This Evening" section.
    pub evening_task_ids: Vec<TaskId>,
}

/// Input fixture for Suite 04 (`04-sync-and-sharing.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncAndSharingInput {
    /// Reference local calendar date.
    pub today: CalendarDate,
    /// Initial shared workspace snapshot.
    pub initial_state: Snapshot,
    /// Optional common ancestor Markdown note for 3-way merge evaluation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_note: Option<String>,
    /// Concurrent operations pushed by devices/collaborators.
    pub concurrent_ops: Vec<OpEnvelope>,
}

/// Expected merge, RBAC, tombstone, and Today-isolation outcomes for Suite 04.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncAndSharingExpected {
    /// Expected push acknowledgements (applied, duplicate, rejected).
    pub acks: Vec<SyncPushAck>,
    /// Expected winning title after LWW scalar conflict resolution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_title: Option<String>,
    /// Expected merged Markdown notes after 3-way merge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_notes: Option<String>,
    /// Expected deterministic order entries after concurrent jittered lexorank inserts.
    #[serde(default)]
    pub expected_order: Vec<OrderEntry>,
    /// Expected tombstone preservation flag (true when resurrection was prevented).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tombstone_preserved: Option<bool>,
    /// Expected isolated per-user Today overlays across shared container collaborators.
    #[serde(default)]
    pub user_today_views: Vec<UserTodayView>,
}

/// Concrete suite type for `contracts/vectors/01-list-visibility.json`.
pub type ListVisibilitySuite = ConformanceSuite<ListVisibilityInput, ListVisibilityExpected>;

/// Concrete suite type for `contracts/vectors/02-tags-and-search.json`.
pub type TagsAndSearchSuite = ConformanceSuite<TagsAndSearchInput, TagsAndSearchExpected>;

/// Concrete suite type for `contracts/vectors/03-recurrence.json`.
pub type RecurrenceSuite = ConformanceSuite<RecurrenceInput, RecurrenceExpected>;

/// Concrete suite type for `contracts/vectors/04-sync-and-sharing.json`.
pub type SyncAndSharingSuite = ConformanceSuite<SyncAndSharingInput, SyncAndSharingExpected>;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;
    use crate::action::FieldPatch;
    use crate::calendar::deterministic_occurrence_uuid;
    use crate::model::PlanningBucket;

    fn contracts_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("contracts")
    }

    fn sample_envelope(seq: u64) -> OpEnvelope {
        OpEnvelope {
            protocol_version: PROTOCOL_VERSION,
            op_id: OpId::new(),
            actor_id: ActorId::new(),
            actor_type: ActorType::Human,
            timestamp_ms: Timestamp::from_millis(1_764_201_600_000 + i64::try_from(seq).unwrap()),
            client_seq: seq,
            action: DomainAction::AssignPersonalPlan {
                user_id: UserId::new(),
                task_id: TaskId::new(),
                planning: PlanningBucket::Scheduled(CalendarDate::new(2026, 11, 27).unwrap()),
                evening_intent: true,
                today_order: FieldPatch::Unchanged,
            },
        }
    }

    #[test]
    fn tag_sync_metadata_preserves_field_stamps_and_explicit_root() {
        let owner_id = UserId::new();
        let tag_id = TagId::new();
        let stamp = FieldStamp::new(Timestamp::from_millis(123), 7, ActorId::new(), OpId::new());
        let metadata = TagSyncMetadata {
            owner_id,
            deletion_clocks: BTreeMap::from([(tag_id, stamp)]),
            parent_clocks: BTreeMap::new(),
            parent_sources: BTreeMap::from([(tag_id, None)]),
        };
        let expected = json!({
            "owner_id": owner_id,
            "deletion_clocks": { (tag_id.to_string()): {
                "timestamp_ms": 123, "logical": 7, "node_id": 0,
                "actor_id": stamp.actor_id, "op_id": stamp.op_id,
            } },
            "parent_clocks": {},
            "parent_sources": { (tag_id.to_string()): null },
        });
        assert_eq!(serde_json::to_value(&metadata).unwrap(), expected);
        assert_eq!(
            serde_json::from_value::<TagSyncMetadata>(expected).unwrap(),
            metadata
        );
    }

    #[test]
    fn wire_dtos_serde_roundtrip() {
        let env1 = sample_envelope(1);
        let env2 = sample_envelope(2);

        let api_err = ApiError::with_details(
            "tombstone_conflict",
            "cannot mutate a purged task",
            json!({ "task_id": "01936c8a-0000-7000-8000-000000000101" }),
        );
        let api_err_json = serde_json::to_string(&api_err).unwrap();
        assert_eq!(
            serde_json::from_str::<ApiError>(&api_err_json).unwrap(),
            api_err
        );

        let push_req = SyncPushRequest {
            protocol_version: PROTOCOL_VERSION,
            device_id: "macbook-pro-01".to_string(),
            ops: vec![env1.clone(), env2.clone()],
        };
        let push_req_json = serde_json::to_string(&push_req).unwrap();
        assert_eq!(
            serde_json::from_str::<SyncPushRequest>(&push_req_json).unwrap(),
            push_req
        );

        let push_resp = SyncPushResponse {
            protocol_version: PROTOCOL_VERSION,
            acks: vec![
                SyncPushAck {
                    op_id: env1.op_id,
                    server_seq: 42,
                    status: PushOpStatus::Applied,
                    error: None,
                },
                SyncPushAck {
                    op_id: env2.op_id,
                    server_seq: 42,
                    status: PushOpStatus::Duplicate,
                    error: None,
                },
                SyncPushAck {
                    op_id: OpId::new(),
                    server_seq: 0,
                    status: PushOpStatus::Rejected,
                    error: Some(api_err.clone()),
                },
            ],
            server_cursor: 42,
            server_time_ms: Timestamp::from_millis(1_764_201_605_000),
        };
        let push_resp_json = serde_json::to_string(&push_resp).unwrap();
        assert_eq!(
            serde_json::from_str::<SyncPushResponse>(&push_resp_json).unwrap(),
            push_resp
        );

        let pull_req = SyncPullRequest {
            protocol_version: PROTOCOL_VERSION,
            cursor: 40,
            limit: 100,
        };
        let pull_req_json = serde_json::to_string(&pull_req).unwrap();
        assert_eq!(
            serde_json::from_str::<SyncPullRequest>(&pull_req_json).unwrap(),
            pull_req
        );

        let record = ServerOpRecord {
            server_seq: 42,
            received_at_ms: Timestamp::from_millis(1_764_201_605_000),
            envelope: env1,
        };
        let pull_resp = SyncPullResponse {
            protocol_version: PROTOCOL_VERSION,
            ops: vec![record.clone()],
            next_cursor: 42,
            has_more: false,
            server_time_ms: Timestamp::from_millis(1_764_201_605_100),
        };
        let pull_resp_json = serde_json::to_string(&pull_resp).unwrap();
        assert_eq!(
            serde_json::from_str::<SyncPullResponse>(&pull_resp_json).unwrap(),
            pull_resp
        );

        let events = vec![
            LiveDeltaEvent::Hello {
                protocol_version: PROTOCOL_VERSION,
                server_cursor: 42,
            },
            LiveDeltaEvent::OpBatch {
                protocol_version: PROTOCOL_VERSION,
                ops: vec![record],
                cursor: 42,
            },
            LiveDeltaEvent::Heartbeat {
                protocol_version: PROTOCOL_VERSION,
                server_time_ms: Timestamp::from_millis(1_764_201_610_000),
            },
            LiveDeltaEvent::ResyncRequired {
                protocol_version: PROTOCOL_VERSION,
                reason: "cursor_compacted".to_string(),
            },
            LiveDeltaEvent::Error {
                protocol_version: PROTOCOL_VERSION,
                error: api_err,
            },
        ];

        let expected_tags = ["hello", "op_batch", "heartbeat", "resync_required", "error"];
        for (event, expected_tag) in events.into_iter().zip(expected_tags) {
            assert_eq!(event.protocol_version(), PROTOCOL_VERSION);
            let value = serde_json::to_value(&event).unwrap();
            assert_eq!(value["type"], expected_tag);
            assert_eq!(value["protocol_version"], PROTOCOL_VERSION);
            let encoded = serde_json::to_string(&event).unwrap();
            let decoded: LiveDeltaEvent = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, event);
        }
    }

    #[test]
    fn conformance_vector_01_list_visibility_validates() {
        let path = contracts_dir()
            .join("vectors")
            .join("01-list-visibility.json");
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let suite: ListVisibilitySuite = serde_json::from_str(&raw)
            .unwrap_or_else(|e| panic!("failed to deserialize {}: {e}", path.display()));

        assert_eq!(suite.protocol_version, PROTOCOL_VERSION);
        assert_eq!(suite.suite_id, "01-list-visibility");
        assert!(suite.cases.len() >= 7);

        let mut saw_warning = false;
        let mut saw_rollover = false;
        let mut saw_yellow_star = false;
        for case in &suite.cases {
            for op in &case.input.actions {
                assert_eq!(op.protocol_version, PROTOCOL_VERSION);
            }
            if !case.expected.non_blocking_warnings.is_empty() {
                saw_warning = true;
                for w in &case.expected.non_blocking_warnings {
                    assert!(
                        w.start_date > w.deadline,
                        "warning {} expected start_date > deadline",
                        case.id
                    );
                }
            }
            if let Some(rollover_date) = case.input.rollover_to_date {
                saw_rollover = true;
                assert!(rollover_date > case.input.today);
                for plan in &case.expected.expected_plans {
                    assert!(!plan.evening_intent);
                }
            }
            if !case.expected.yellow_star_in_anytime.is_empty() {
                saw_yellow_star = true;
            }
        }
        assert!(saw_warning, "suite 01 must cover start > deadline warning");
        assert!(saw_rollover, "suite 01 must cover midnight rollover");
        assert!(
            saw_yellow_star,
            "suite 01 must cover Today/Anytime yellow star overlap"
        );
    }

    #[test]
    fn conformance_vector_02_tags_and_search_validates() {
        let path = contracts_dir()
            .join("vectors")
            .join("02-tags-and-search.json");
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let suite: TagsAndSearchSuite = serde_json::from_str(&raw)
            .unwrap_or_else(|e| panic!("failed to deserialize {}: {e}", path.display()));

        assert_eq!(suite.protocol_version, PROTOCOL_VERSION);
        assert_eq!(suite.suite_id, "02-tags-and-search");
        assert!(suite.cases.len() >= 5);

        let mut saw_quick_find = false;
        let mut saw_deep_search = false;
        let mut saw_multi_tag_and = false;
        let mut saw_inherited = false;

        for case in &suite.cases {
            if case.input.search_mode == SearchMode::QuickFind && case.input.search_text.is_some() {
                saw_quick_find = true;
            }
            if case.input.search_mode == SearchMode::DeepSearch && case.input.include_logbook {
                saw_deep_search = true;
            }
            if case.input.tag_filter_ids.len() >= 2 {
                saw_multi_tag_and = true;
            }
            if case
                .expected
                .effective_tags_by_task
                .iter()
                .any(|entry| !entry.inherited_tag_ids.is_empty())
            {
                saw_inherited = true;
            }
        }

        assert!(saw_quick_find, "suite 02 must cover Quick Find");
        assert!(saw_deep_search, "suite 02 must cover Deep Search + Logbook");
        assert!(
            saw_multi_tag_and,
            "suite 02 must cover multi-tag AND filter"
        );
        assert!(
            saw_inherited,
            "suite 02 must cover inherited Area/Project tags"
        );
    }

    #[test]
    fn conformance_vector_03_recurrence_validates_deterministic_uuidv5() {
        let path = contracts_dir().join("vectors").join("03-recurrence.json");
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let suite: RecurrenceSuite = serde_json::from_str(&raw)
            .unwrap_or_else(|e| panic!("failed to deserialize {}: {e}", path.display()));

        assert_eq!(suite.protocol_version, PROTOCOL_VERSION);
        assert_eq!(suite.suite_id, "03-recurrence");
        assert!(suite.cases.len() >= 5);

        let mut total_occurrences = 0usize;
        for case in &suite.cases {
            for comp in &case.input.completions {
                assert_eq!(comp.action.protocol_version, PROTOCOL_VERSION);
            }
            assert!(
                !case.expected.occurrences.is_empty(),
                "case {} must specify expected occurrences",
                case.id
            );
            for occ in &case.expected.occurrences {
                total_occurrences += 1;
                let expected_id =
                    deterministic_occurrence_uuid(case.input.template.id, occ.occurrence_date);
                assert_eq!(
                    occ.task_id, expected_id,
                    "case {} occurrence {} task_id mismatch",
                    case.id, occ.occurrence_date
                );
            }
        }
        assert!(total_occurrences >= 10);
    }

    #[test]
    fn conformance_vector_04_sync_and_sharing_validates() {
        let path = contracts_dir()
            .join("vectors")
            .join("04-sync-and-sharing.json");
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let suite: SyncAndSharingSuite = serde_json::from_str(&raw)
            .unwrap_or_else(|e| panic!("failed to deserialize {}: {e}", path.display()));

        assert_eq!(suite.protocol_version, PROTOCOL_VERSION);
        assert_eq!(suite.suite_id, "04-sync-and-sharing");
        assert!(suite.cases.len() >= 5);

        let mut saw_lww = false;
        let mut saw_note_merge = false;
        let mut saw_lexorank = false;
        let mut saw_tombstone = false;
        let mut saw_sharing_isolation = false;

        for case in &suite.cases {
            for op in &case.input.concurrent_ops {
                assert_eq!(op.protocol_version, PROTOCOL_VERSION);
            }
            assert_eq!(
                case.expected.acks.len(),
                case.input.concurrent_ops.len(),
                "case {} ack count must match op count",
                case.id
            );
            if case.expected.resolved_title.is_some() {
                saw_lww = true;
            }
            if case.input.base_note.is_some() && case.expected.resolved_notes.is_some() {
                saw_note_merge = true;
            }
            if case.expected.expected_order.len() >= 2 {
                saw_lexorank = true;
                for pair in case.expected.expected_order.windows(2) {
                    assert!(
                        pair[0].position < pair[1].position,
                        "expected_order in {} must be strictly ascending",
                        case.id
                    );
                }
            }
            if case.expected.tombstone_preserved == Some(true) {
                saw_tombstone = true;
            }
            if case.expected.user_today_views.len() >= 2 {
                saw_sharing_isolation = true;
            }
        }

        assert!(saw_lww, "suite 04 must cover concurrent LWW scalar edits");
        assert!(
            saw_note_merge,
            "suite 04 must cover 3-way Markdown note merge"
        );
        assert!(
            saw_lexorank,
            "suite 04 must cover jittered lexorank concurrent insert"
        );
        assert!(
            saw_tombstone,
            "suite 04 must cover tombstone resurrection protection"
        );
        assert!(
            saw_sharing_isolation,
            "suite 04 must cover shared Project UserTaskPlan Today isolation"
        );
    }

    #[test]
    fn sync_protocol_schema_is_valid_json_with_expected_defs() {
        let path = contracts_dir().join("sync-protocol.schema.json");
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let schema: serde_json::Value = serde_json::from_str(&raw)
            .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));

        assert_eq!(
            schema["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        let defs = schema["$defs"]
            .as_object()
            .expect("sync-protocol.schema.json must contain $defs object");

        for expected_def in [
            "ProtocolVersion",
            "OpEnvelope",
            "ServerOpRecord",
            "PushOpStatus",
            "SyncPushRequest",
            "SyncPushAck",
            "SyncPushResponse",
            "SyncPullRequest",
            "SyncPullResponse",
            "LiveDeltaEvent",
            "ApiError",
            "DomainAction",
        ] {
            assert!(
                defs.contains_key(expected_def),
                "sync-protocol.schema.json missing $defs.{expected_def}"
            );
        }
    }
}
