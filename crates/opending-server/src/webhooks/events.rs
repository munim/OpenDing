//! Subscribed outbound webhook event catalog and structured payload mapper.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use opending_core::wire::OpEnvelope;
use opending_core::{ActorId, ActorType, DomainAction, ShareGrant, Timestamp, UserId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

/// Synthetic event type sent on `POST /api/v1/webhooks/{id}/test` connectivity checks.
pub const TEST_PING_EVENT: &str = "webhook.test";

/// Exact set of 8 subscribable outbound webhook event types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WebhookEventType {
    /// A new task was created.
    #[serde(rename = "task.created")]
    TaskCreated,
    /// An existing task's content, schedule metadata, deadline, effort, parent, or restore state changed.
    #[serde(rename = "task.updated")]
    TaskUpdated,
    /// A task was marked completed.
    #[serde(rename = "task.completed")]
    TaskCompleted,
    /// A completed or canceled task was reopened.
    #[serde(rename = "task.reopened")]
    TaskReopened,
    /// A task was soft-deleted into Trash.
    #[serde(rename = "task.trashed")]
    TaskTrashed,
    /// A new project was created (directly or converted from a task).
    #[serde(rename = "project.created")]
    ProjectCreated,
    /// A project was marked completed.
    #[serde(rename = "project.completed")]
    ProjectCompleted,
    /// A collaborator accepted an invite and was added to a shared Area or Project.
    #[serde(rename = "share.member_added")]
    ShareMemberAdded,
}

/// All 8 canonical subscribable webhook events in deterministic display order.
pub const ALL_WEBHOOK_EVENTS: [WebhookEventType; 8] = [
    WebhookEventType::TaskCreated,
    WebhookEventType::TaskUpdated,
    WebhookEventType::TaskCompleted,
    WebhookEventType::TaskReopened,
    WebhookEventType::TaskTrashed,
    WebhookEventType::ProjectCreated,
    WebhookEventType::ProjectCompleted,
    WebhookEventType::ShareMemberAdded,
];

impl WebhookEventType {
    /// Canonical dot-separated wire event name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TaskCreated => "task.created",
            Self::TaskUpdated => "task.updated",
            Self::TaskCompleted => "task.completed",
            Self::TaskReopened => "task.reopened",
            Self::TaskTrashed => "task.trashed",
            Self::ProjectCreated => "project.created",
            Self::ProjectCompleted => "project.completed",
            Self::ShareMemberAdded => "share.member_added",
        }
    }

    /// Returns all 8 canonical event names as static string slices.
    #[must_use]
    pub fn all_names() -> Vec<&'static str> {
        ALL_WEBHOOK_EVENTS.iter().map(|e| e.as_str()).collect()
    }
}

impl fmt::Display for WebhookEventType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WebhookEventType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "task.created" => Ok(Self::TaskCreated),
            "task.updated" => Ok(Self::TaskUpdated),
            "task.completed" => Ok(Self::TaskCompleted),
            "task.reopened" => Ok(Self::TaskReopened),
            "task.trashed" => Ok(Self::TaskTrashed),
            "project.created" => Ok(Self::ProjectCreated),
            "project.completed" => Ok(Self::ProjectCompleted),
            "share.member_added" => Ok(Self::ShareMemberAdded),
            other => Err(format!(
                "unknown webhook event '{other}'; supported events: {}",
                ALL_WEBHOOK_EVENTS
                    .iter()
                    .map(|e| e.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

/// Validates and deduplicates a list of subscribed event names.
pub fn validate_subscribed_events(raw: &[String]) -> Result<Vec<String>, String> {
    if raw.is_empty() {
        return Err("at least one webhook event must be selected".to_string());
    }
    let mut parsed = BTreeSet::new();
    for item in raw {
        parsed.insert(WebhookEventType::from_str(item)?);
    }
    Ok(parsed.into_iter().map(|e| e.as_str().to_string()).collect())
}

/// Canonical outbound JSON payload envelope delivered to webhook endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookEventPayload {
    /// Unique event identifier (UUIDv7).
    pub id: Uuid,
    /// Dot-separated event name (one of the 8 subscribed types or `webhook.test`).
    pub event: String,
    /// Server event timestamp (UTC epoch ms).
    pub timestamp: Timestamp,
    /// Actor who triggered the event.
    pub actor_id: ActorId,
    /// Actor classification (`human`, `agent`, `integration`).
    pub actor_type: ActorType,
    /// Structured event-specific data payload.
    pub data: Value,
}

/// Maps a committed [`OpEnvelope`] into a structured outbound webhook event, if subscribed.
#[must_use]
pub fn map_op_to_event(
    envelope: &OpEnvelope,
    received_at_ms: Timestamp,
) -> Option<(WebhookEventType, WebhookEventPayload)> {
    let (event_type, data) = match &envelope.action {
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
        } => (
            WebhookEventType::TaskCreated,
            json!({
                "op_id": envelope.op_id,
                "task_id": task_id,
                "title": title,
                "notes": notes,
                "processing": processing,
                "parent": parent,
                "deadline": deadline,
                "effort_minutes": effort_minutes,
                "assignee_id": assignee_id,
                "source_url": source_url,
                "tag_ids": tag_ids,
            }),
        ),
        DomainAction::UpdateTaskContent {
            task_id,
            title,
            notes,
            assignee_id,
            source_url,
        } => (
            WebhookEventType::TaskUpdated,
            json!({
                "op_id": envelope.op_id,
                "task_id": task_id,
                "change": "content",
                "title": title,
                "notes": notes,
                "assignee_id": assignee_id,
                "source_url": source_url,
            }),
        ),
        DomainAction::AssignDeadline { task_id, deadline } => (
            WebhookEventType::TaskUpdated,
            json!({
                "op_id": envelope.op_id,
                "task_id": task_id,
                "change": "deadline",
                "deadline": deadline,
            }),
        ),
        DomainAction::SetEffort {
            task_id,
            effort_minutes,
        } => (
            WebhookEventType::TaskUpdated,
            json!({
                "op_id": envelope.op_id,
                "task_id": task_id,
                "change": "effort",
                "effort_minutes": effort_minutes,
            }),
        ),
        DomainAction::MoveTask {
            task_id,
            parent,
            processing,
        } => (
            WebhookEventType::TaskUpdated,
            json!({
                "op_id": envelope.op_id,
                "task_id": task_id,
                "change": "move",
                "parent": parent,
                "processing": processing,
            }),
        ),
        DomainAction::RestoreTask { task_id } => (
            WebhookEventType::TaskUpdated,
            json!({
                "op_id": envelope.op_id,
                "task_id": task_id,
                "change": "restored",
            }),
        ),
        DomainAction::CompleteTask {
            task_id,
            completed_by,
        } => (
            WebhookEventType::TaskCompleted,
            json!({
                "op_id": envelope.op_id,
                "task_id": task_id,
                "completed_by": completed_by,
            }),
        ),
        DomainAction::ReopenTask { task_id } => (
            WebhookEventType::TaskReopened,
            json!({
                "op_id": envelope.op_id,
                "task_id": task_id,
            }),
        ),
        DomainAction::TrashTask { task_id } => (
            WebhookEventType::TaskTrashed,
            json!({
                "op_id": envelope.op_id,
                "task_id": task_id,
            }),
        ),
        DomainAction::CreateProject {
            project_id,
            title,
            notes,
            area_id,
            planning,
            deadline,
            tag_ids,
        } => (
            WebhookEventType::ProjectCreated,
            json!({
                "op_id": envelope.op_id,
                "project_id": project_id,
                "title": title,
                "notes": notes,
                "area_id": area_id,
                "planning": planning,
                "deadline": deadline,
                "tag_ids": tag_ids,
            }),
        ),
        DomainAction::ConvertTaskToProject {
            task_id,
            new_project_id,
            area_id,
        } => (
            WebhookEventType::ProjectCreated,
            json!({
                "op_id": envelope.op_id,
                "project_id": new_project_id,
                "converted_from_task_id": task_id,
                "area_id": area_id,
            }),
        ),
        DomainAction::CompleteProject { project_id } => (
            WebhookEventType::ProjectCompleted,
            json!({
                "op_id": envelope.op_id,
                "project_id": project_id,
            }),
        ),
        DomainAction::CreateHeading { .. }
        | DomainAction::RenameHeading { .. }
        | DomainAction::ArchiveHeading { .. }
        | DomainAction::UnarchiveHeading { .. }
        | DomainAction::TrashHeading { .. }
        | DomainAction::RestoreHeading { .. }
        | DomainAction::PurgeTrashed { .. } => return None,
        _ => return None,
    };

    let payload = WebhookEventPayload {
        id: Uuid::now_v7(),
        event: event_type.as_str().to_string(),
        timestamp: received_at_ms,
        actor_id: envelope.actor_id,
        actor_type: envelope.actor_type,
        data,
    };
    Some((event_type, payload))
}

/// Builds a `share.member_added` event payload when a collaborator joins a shared container.
#[must_use]
pub fn build_share_member_added_event(
    actor_id: UserId,
    actor_type: ActorType,
    grant: &ShareGrant,
    timestamp: Timestamp,
) -> WebhookEventPayload {
    WebhookEventPayload {
        id: Uuid::now_v7(),
        event: WebhookEventType::ShareMemberAdded.as_str().to_string(),
        timestamp,
        actor_id: ActorId::from_uuid(actor_id.as_uuid()),
        actor_type,
        data: json!({
            "scope": grant.scope,
            "member_user_id": grant.user_id,
            "role": grant.role,
            "granted_by": grant.granted_by,
            "created_at": grant.created_at,
            "updated_at": grant.updated_at,
        }),
    }
}

/// Builds a `webhook.test` ping payload for `POST /api/v1/webhooks/{id}/test`.
#[must_use]
pub fn build_test_ping_event(
    webhook_id: Uuid,
    actor_id: UserId,
    actor_type: ActorType,
    timestamp: Timestamp,
) -> WebhookEventPayload {
    WebhookEventPayload {
        id: Uuid::now_v7(),
        event: TEST_PING_EVENT.to_string(),
        timestamp,
        actor_id: ActorId::from_uuid(actor_id.as_uuid()),
        actor_type,
        data: json!({
            "webhook_id": webhook_id,
            "message": "OpenDing webhook connectivity test",
        }),
    }
}
