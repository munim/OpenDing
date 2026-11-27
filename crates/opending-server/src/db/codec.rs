//! Shared column encoding/decoding helpers for SQLite and PostgreSQL adapters.

use std::fmt::Display;
use std::str::FromStr;

use opending_core::{
    ActorType, AreaId, CalendarDate, ExternalSyncMode, HeadingId, IanaTz, LifecycleState,
    LocalWallTime, OrderContext, OrderKey, PlanningBucket, ProcessingState, ProjectId,
    ReminderState, RepeatMode, RepeatTargetKind, ShareRole, ShareScope, TaskId, TaskParent,
    Timestamp, UserId,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::db::error::{DbError, DbResult};

pub(crate) fn parse_id<T>(raw: &str, field: &str) -> DbResult<T>
where
    T: FromStr,
    T::Err: Display,
{
    raw.parse::<T>()
        .map_err(|err| DbError::Query(format!("invalid {field} '{raw}': {err}")))
}

pub(crate) fn parse_opt_id<T>(raw: Option<String>, field: &str) -> DbResult<Option<T>>
where
    T: FromStr,
    T::Err: Display,
{
    raw.map(|s| parse_id(&s, field)).transpose()
}

pub(crate) fn parse_date(raw: &str, field: &str) -> DbResult<CalendarDate> {
    CalendarDate::from_str(raw)
        .map_err(|err| DbError::Query(format!("invalid ISO date in {field} '{raw}': {err}")))
}

pub(crate) fn parse_opt_date(raw: Option<String>, field: &str) -> DbResult<Option<CalendarDate>> {
    raw.map(|s| parse_date(&s, field)).transpose()
}

pub(crate) fn parse_wall_time(raw: &str, field: &str) -> DbResult<LocalWallTime> {
    LocalWallTime::from_str(raw)
        .map_err(|err| DbError::Query(format!("invalid wall time in {field} '{raw}': {err}")))
}

pub(crate) fn parse_opt_wall_time(
    raw: Option<String>,
    field: &str,
) -> DbResult<Option<LocalWallTime>> {
    raw.map(|s| parse_wall_time(&s, field)).transpose()
}

pub(crate) fn parse_iana_tz(raw: &str, field: &str) -> DbResult<IanaTz> {
    IanaTz::new(raw)
        .map_err(|err| DbError::Query(format!("invalid timezone in {field} '{raw}': {err}")))
}

pub(crate) fn parse_order_key(raw: &str, field: &str) -> DbResult<OrderKey> {
    OrderKey::new(raw)
        .map_err(|err| DbError::Query(format!("invalid order key in {field} '{raw}': {err}")))
}

pub(crate) fn parse_opt_order_key(raw: Option<String>, field: &str) -> DbResult<Option<OrderKey>> {
    raw.map(|s| parse_order_key(&s, field)).transpose()
}

pub(crate) fn encode_planning(planning: PlanningBucket) -> (&'static str, Option<String>) {
    match planning {
        PlanningBucket::Active => ("active", None),
        PlanningBucket::Scheduled(date) => ("scheduled", Some(date.to_string())),
        PlanningBucket::Someday => ("someday", None),
    }
}

pub(crate) fn decode_planning(state: &str, start_date: Option<String>) -> DbResult<PlanningBucket> {
    match state {
        "active" => Ok(PlanningBucket::Active),
        "scheduled" => {
            let raw = start_date.ok_or_else(|| {
                DbError::Query("scheduled planning state missing start_date".to_string())
            })?;
            Ok(PlanningBucket::Scheduled(parse_date(&raw, "start_date")?))
        }
        "someday" => Ok(PlanningBucket::Someday),
        other => Err(DbError::Query(format!("invalid planning_state '{other}'"))),
    }
}

pub(crate) fn encode_lifecycle(lifecycle: LifecycleState) -> (&'static str, Option<i64>) {
    match lifecycle {
        LifecycleState::Open => ("open", None),
        LifecycleState::Completed { at } => ("completed", Some(at.as_millis())),
        LifecycleState::Canceled { at } => ("canceled", Some(at.as_millis())),
    }
}

pub(crate) fn decode_lifecycle(status: &str, at: Option<i64>) -> DbResult<LifecycleState> {
    match status {
        "open" => Ok(LifecycleState::Open),
        "completed" => {
            let ms = at.ok_or_else(|| {
                DbError::Query("completed lifecycle state missing lifecycle_at".to_string())
            })?;
            Ok(LifecycleState::Completed {
                at: Timestamp::from_millis(ms),
            })
        }
        "canceled" => {
            let ms = at.ok_or_else(|| {
                DbError::Query("canceled lifecycle state missing lifecycle_at".to_string())
            })?;
            Ok(LifecycleState::Canceled {
                at: Timestamp::from_millis(ms),
            })
        }
        other => Err(DbError::Query(format!(
            "invalid lifecycle_status '{other}'"
        ))),
    }
}

pub(crate) const fn encode_processing(state: ProcessingState) -> &'static str {
    match state {
        ProcessingState::Inbox => "inbox",
        ProcessingState::Processed => "processed",
    }
}

pub(crate) fn decode_processing(raw: &str) -> DbResult<ProcessingState> {
    match raw {
        "inbox" => Ok(ProcessingState::Inbox),
        "processed" => Ok(ProcessingState::Processed),
        other => Err(DbError::Query(format!(
            "invalid processing_state '{other}'"
        ))),
    }
}

pub(crate) fn encode_task_parent(
    parent: Option<TaskParent>,
) -> (Option<String>, Option<String>, Option<String>) {
    match parent {
        None => (None, None, None),
        Some(TaskParent::Area(area_id)) => (Some(area_id.to_string()), None, None),
        Some(TaskParent::Project {
            project_id,
            heading_id,
        }) => (
            None,
            Some(project_id.to_string()),
            heading_id.map(|h| h.to_string()),
        ),
    }
}

pub(crate) fn decode_task_parent(
    area_id: Option<String>,
    project_id: Option<String>,
    heading_id: Option<String>,
) -> DbResult<Option<TaskParent>> {
    match (area_id, project_id, heading_id) {
        (Some(aid), None, None) => Ok(Some(TaskParent::Area(parse_id::<AreaId>(&aid, "area_id")?))),
        (None, Some(pid), hid) => Ok(Some(TaskParent::Project {
            project_id: parse_id::<ProjectId>(&pid, "project_id")?,
            heading_id: parse_opt_id::<HeadingId>(hid, "heading_id")?,
        })),
        (None, None, None) => Ok(None),
        _ => Err(DbError::Query(
            "inconsistent task parent columns (area_id/project_id/heading_id)".to_string(),
        )),
    }
}

pub(crate) fn encode_reminder_state(state: ReminderState) -> (&'static str, Option<i64>) {
    match state {
        ReminderState::Pending => ("pending", None),
        ReminderState::Delivered { at } => ("delivered", Some(at.as_millis())),
        ReminderState::Snoozed { until } => ("snoozed", Some(until.as_millis())),
        ReminderState::Dismissed { at } => ("dismissed", Some(at.as_millis())),
    }
}

pub(crate) fn decode_reminder_state(status: &str, at: Option<i64>) -> DbResult<ReminderState> {
    match status {
        "pending" => Ok(ReminderState::Pending),
        "delivered" => Ok(ReminderState::Delivered {
            at: Timestamp::from_millis(at.ok_or_else(|| {
                DbError::Query("delivered reminder missing state_at".to_string())
            })?),
        }),
        "snoozed" => Ok(ReminderState::Snoozed {
            until: Timestamp::from_millis(
                at.ok_or_else(|| DbError::Query("snoozed reminder missing state_at".to_string()))?,
            ),
        }),
        "dismissed" => Ok(ReminderState::Dismissed {
            at: Timestamp::from_millis(at.ok_or_else(|| {
                DbError::Query("dismissed reminder missing state_at".to_string())
            })?),
        }),
        other => Err(DbError::Query(format!("invalid reminder state '{other}'"))),
    }
}

pub(crate) const fn encode_repeat_target(kind: RepeatTargetKind) -> &'static str {
    match kind {
        RepeatTargetKind::Task => "task",
        RepeatTargetKind::Project => "project",
    }
}

pub(crate) fn decode_repeat_target(raw: &str) -> DbResult<RepeatTargetKind> {
    match raw {
        "task" => Ok(RepeatTargetKind::Task),
        "project" => Ok(RepeatTargetKind::Project),
        other => Err(DbError::Query(format!(
            "invalid repeat target_kind '{other}'"
        ))),
    }
}

pub(crate) const fn encode_repeat_mode(mode: RepeatMode) -> &'static str {
    match mode {
        RepeatMode::FixedSchedule => "fixed_schedule",
        RepeatMode::AfterCompletion => "after_completion",
    }
}

pub(crate) fn decode_repeat_mode(raw: &str) -> DbResult<RepeatMode> {
    match raw {
        "fixed_schedule" => Ok(RepeatMode::FixedSchedule),
        "after_completion" => Ok(RepeatMode::AfterCompletion),
        other => Err(DbError::Query(format!("invalid repeat mode '{other}'"))),
    }
}

pub(crate) fn encode_order_context(
    owner_id: UserId,
    context: OrderContext,
) -> (&'static str, String) {
    match context {
        OrderContext::Inbox => ("inbox", owner_id.to_string()),
        OrderContext::Area(id) => ("area", id.to_string()),
        OrderContext::Project(id) => ("project", id.to_string()),
        OrderContext::Heading(id) => ("heading", id.to_string()),
        OrderContext::Checklist(id) => ("checklist", id.to_string()),
        OrderContext::Tags => ("tags", owner_id.to_string()),
        OrderContext::PersonalToday(uid) => ("personal_today", uid.to_string()),
    }
}

pub(crate) fn decode_order_context(kind: &str, context_id: &str) -> DbResult<OrderContext> {
    match kind {
        "inbox" => Ok(OrderContext::Inbox),
        "area" => Ok(OrderContext::Area(parse_id::<AreaId>(
            context_id,
            "context_id",
        )?)),
        "project" => Ok(OrderContext::Project(parse_id::<ProjectId>(
            context_id,
            "context_id",
        )?)),
        "heading" => Ok(OrderContext::Heading(parse_id::<HeadingId>(
            context_id,
            "context_id",
        )?)),
        "checklist" => Ok(OrderContext::Checklist(parse_id::<TaskId>(
            context_id,
            "context_id",
        )?)),
        "tags" => Ok(OrderContext::Tags),
        "personal_today" => Ok(OrderContext::PersonalToday(parse_id::<UserId>(
            context_id,
            "context_id",
        )?)),
        other => Err(DbError::Query(format!(
            "invalid order context_kind '{other}'"
        ))),
    }
}

pub(crate) fn encode_share_scope(scope: ShareScope) -> (&'static str, String) {
    match scope {
        ShareScope::Area(id) => ("area", id.to_string()),
        ShareScope::Project(id) => ("project", id.to_string()),
    }
}

pub(crate) fn decode_share_scope(resource_type: &str, resource_id: &str) -> DbResult<ShareScope> {
    match resource_type {
        "area" => Ok(ShareScope::Area(parse_id::<AreaId>(
            resource_id,
            "resource_id",
        )?)),
        "project" => Ok(ShareScope::Project(parse_id::<ProjectId>(
            resource_id,
            "resource_id",
        )?)),
        other => Err(DbError::Query(format!("invalid resource_type '{other}'"))),
    }
}

pub(crate) const fn encode_share_role(role: ShareRole) -> &'static str {
    match role {
        ShareRole::Owner => "owner",
        ShareRole::Editor => "editor",
        ShareRole::Viewer => "viewer",
    }
}

pub(crate) fn decode_share_role(raw: &str) -> DbResult<ShareRole> {
    match raw {
        "owner" => Ok(ShareRole::Owner),
        "editor" => Ok(ShareRole::Editor),
        "viewer" => Ok(ShareRole::Viewer),
        other => Err(DbError::Query(format!("invalid share role '{other}'"))),
    }
}

pub(crate) const fn encode_actor_type(actor_type: ActorType) -> &'static str {
    match actor_type {
        ActorType::Human => "human",
        ActorType::Agent => "agent",
        ActorType::Integration => "integration",
    }
}

pub(crate) fn decode_actor_type(raw: &str) -> DbResult<ActorType> {
    match raw {
        "human" => Ok(ActorType::Human),
        "agent" => Ok(ActorType::Agent),
        "integration" => Ok(ActorType::Integration),
        other => Err(DbError::Query(format!("invalid actor_type '{other}'"))),
    }
}

pub(crate) const fn encode_external_sync_mode(mode: ExternalSyncMode) -> &'static str {
    match mode {
        ExternalSyncMode::LinkOnly => "link_only",
        ExternalSyncMode::TwoWayComplete => "two_way_complete",
    }
}

pub(crate) fn decode_external_sync_mode(raw: &str) -> DbResult<ExternalSyncMode> {
    match raw {
        "link_only" => Ok(ExternalSyncMode::LinkOnly),
        "two_way_complete" => Ok(ExternalSyncMode::TwoWayComplete),
        other => Err(DbError::Query(format!("invalid sync_mode '{other}'"))),
    }
}

pub(crate) fn encode_json<T: Serialize>(value: &T, field: &str) -> DbResult<String> {
    serde_json::to_string(value)
        .map_err(|err| DbError::InvalidInput(format!("failed to serialize {field}: {err}")))
}

pub(crate) fn decode_json<T: DeserializeOwned>(raw: &str, field: &str) -> DbResult<T> {
    serde_json::from_str(raw)
        .map_err(|err| DbError::Query(format!("failed to deserialize {field}: {err}")))
}

/// Strips NUL bytes and surrounding whitespace from a free-text search query.
///
/// Prevents C-string truncation in SQLite FTS5 and `0x00` UTF-8 errors in PostgreSQL.
pub(crate) fn sanitize_fts_query(raw: &str) -> Option<String> {
    let cleaned = raw.replace('\0', " ");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Converts a free-text search query into a safe SQLite FTS5 `MATCH` expression.
///
/// Strips NUL bytes and quotes each whitespace-separated term to prevent FTS5 syntax errors.
pub(crate) fn fts5_match_query(raw: &str) -> Option<String> {
    let cleaned = sanitize_fts_query(raw)?;
    let tokens: Vec<String> = cleaned
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(|token| {
            let escaped = token.replace('"', "\"\"");
            format!("\"{escaped}\"")
        })
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}
