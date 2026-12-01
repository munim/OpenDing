//! Authoritative `/api/v1/*` REST API handlers.
//!
//! Every mutation constructs canonical [`OpEnvelope`]s (`DomainAction`) and routes them
//! through [`crate::sync::SyncService::push`] so ACLs, attribution, `OpLogEntry` persistence,
//! and live WebSocket/SSE fan-out are uniformly enforced.

use std::collections::HashMap;
use std::str::FromStr;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use opending_core::parser::{
    ProjectRef, finalize_capture_tokens, parse_natural_calendar_date, parse_natural_date,
};
use opending_core::query::{
    LogbookFilter, ViewKind, ViewQuery, ViewResult, evaluate_view, timestamp_to_calendar_date,
    workspace_state_from_snapshot,
};
use opending_core::search::{CommandPaletteTab, SearchQuery, SearchResults, search};
use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION, SearchMode};
use opending_core::{
    ActorId, Area, AreaId, CalendarDate, ChecklistItemId, DomainAction, ExternalRefId,
    ExternalSyncMode, FieldPatch, Heading, HeadingId, IanaTz, LifecycleState, OpId, OrderKey,
    PlanningBucket, ProcessingState, Project, ProjectId, ReminderId, ShareScope, Tag, TagId,
    TagTarget, Task, TaskId, TaskParent, UserId, UserTaskPlan,
};
use serde::{Deserialize, Deserializer, Serialize};
use url::Url;

use crate::api::error::ApiError;
use crate::api::idempotency::{
    CachedIdempotentResponse, IdempotencyScopeKey, extract_idempotency_key,
};
use crate::api::openapi::{api_docs_html, openapi_spec};
use crate::app::AppState;
use crate::auth::crypto::now_timestamp;
use crate::auth::{AuthContext, Scope};
use crate::sharing::EntityRef;
use crate::sync::{MAX_PUSH_BATCH_SIZE, PushRequest, PushResponse};

const API_DEVICE_ID: &str = "rest-api";
const MAX_URL_LEN: usize = 2_048;

// ============================================================================
// Helper Deserializers & Envelopes
// ============================================================================

const fn default_true() -> bool {
    true
}

fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

fn double_opt_to_patch<T>(opt: Option<Option<T>>) -> FieldPatch<T> {
    match opt {
        None => FieldPatch::Unchanged,
        Some(None) => FieldPatch::Clear,
        Some(Some(val)) => FieldPatch::Set(val),
    }
}

/// Generic `{ "items": [...] }` collection wrapper aligned with `contracts/openapi.yaml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemsResponse<T> {
    /// Result items.
    pub items: Vec<T>,
}

fn validate_http_url(raw: &str, field: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_url",
            format!("{field} must not be empty"),
        ));
    }
    if trimmed.len() > MAX_URL_LEN {
        return Err(ApiError::bad_request(
            "invalid_url",
            format!("{field} exceeds maximum length of {MAX_URL_LEN} bytes"),
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|err| {
        ApiError::bad_request("invalid_url", format!("invalid {field} '{trimmed}': {err}"))
    })?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed.to_string()),
        scheme => Err(ApiError::bad_request(
            "invalid_url",
            format!("unsupported URL scheme '{scheme}' in {field}; only http/https allowed"),
        )),
    }
}

fn utc_today(utc_offset_minutes: i32) -> CalendarDate {
    timestamp_to_calendar_date(now_timestamp(), utc_offset_minutes)
        .unwrap_or_else(|| CalendarDate::new(2026, 1, 1).expect("valid fallback date"))
}

fn build_envelopes(auth: &AuthContext, actions: Vec<DomainAction>) -> Vec<OpEnvelope> {
    let now = now_timestamp();
    let actor_id = ActorId::from_uuid(auth.user_id.as_uuid());
    actions
        .into_iter()
        .enumerate()
        .map(|(idx, action)| OpEnvelope {
            protocol_version: PROTOCOL_VERSION,
            op_id: OpId::new(),
            actor_id,
            actor_type: auth.actor_type,
            timestamp_ms: now,
            client_seq: (idx as u64) + 1,
            action,
        })
        .collect()
}

async fn push_actions(
    state: &AppState,
    auth: &AuthContext,
    actions: Vec<DomainAction>,
) -> Result<(Vec<OpId>, PushResponse), ApiError> {
    let mut all_op_ids = Vec::with_capacity(actions.len());
    let mut last_resp: Option<PushResponse> = None;

    let mut remaining = actions.into_iter();
    loop {
        let chunk: Vec<DomainAction> = remaining.by_ref().take(MAX_PUSH_BATCH_SIZE).collect();
        if chunk.is_empty() {
            break;
        }
        let envelopes = build_envelopes(auth, chunk);
        all_op_ids.extend(envelopes.iter().map(|e| e.op_id));
        let push_req = PushRequest {
            protocol_version: PROTOCOL_VERSION,
            device_id: API_DEVICE_ID.to_string(),
            ops: envelopes,
        };
        let resp = state.sync.push(auth, push_req).await?;
        ApiError::ensure_push_accepted(&resp)?;
        last_resp = Some(resp);
    }

    let resp = match last_resp {
        Some(r) => r,
        None => {
            let push_req = PushRequest {
                protocol_version: PROTOCOL_VERSION,
                device_id: API_DEVICE_ID.to_string(),
                ops: Vec::new(),
            };
            let r = state.sync.push(auth, push_req).await?;
            ApiError::ensure_push_accepted(&r)?;
            r
        }
    };
    Ok((all_op_ids, resp))
}

fn parse_view_kind(raw: &str) -> Result<ViewKind, ApiError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "inbox" => Ok(ViewKind::Inbox),
        "today" => Ok(ViewKind::Today),
        "upcoming" => Ok(ViewKind::Upcoming),
        "anytime" => Ok(ViewKind::Anytime),
        "someday" => Ok(ViewKind::Someday),
        "logbook" => Ok(ViewKind::Logbook),
        "trash" => Ok(ViewKind::Trash),
        other => Err(ApiError::bad_request(
            "invalid_view",
            format!(
                "unknown view '{other}'; expected inbox, today, upcoming, anytime, someday, logbook, or trash"
            ),
        )),
    }
}

fn parse_tag_ids_csv(raw: Option<&str>) -> Result<Vec<TagId>, ApiError> {
    let Some(csv) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for part in csv.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let id = TagId::from_str(trimmed).map_err(|err| {
            ApiError::bad_request(
                "invalid_tag_id",
                format!("invalid tag id '{trimmed}': {err}"),
            )
        })?;
        out.push(id);
    }
    Ok(out)
}

fn extract_task_ids_from_view(result: &ViewResult) -> Vec<TaskId> {
    match result {
        ViewResult::Inbox(v) => v.task_ids(),
        ViewResult::Today(v) => v.all_task_ids(),
        ViewResult::Upcoming(v) => v.scheduled_task_ids(),
        ViewResult::Anytime(v) => v.all_task_ids(),
        ViewResult::Someday(v) => v.task_ids(),
        ViewResult::Logbook(v) => v.tasks.iter().map(|t| t.task_id).collect(),
        ViewResult::Trash(v) => v.tasks.iter().map(|t| t.task_id).collect(),
        _ => Vec::new(),
    }
}

// ============================================================================
// Request & Response DTOs
// ============================================================================

/// External reference input accepted by `POST /api/v1/inbox/capture`.
#[derive(Debug, Clone, Deserialize)]
pub struct CaptureExternalRefInput {
    /// External provider identifier (e.g. `"github"`, `"jira"`, `"email"`).
    pub provider: String,
    /// Provider-specific entity identifier.
    pub external_id: String,
    /// Canonical external web URL (`http://` or `https://`).
    pub external_url: String,
    /// Optional last observed remote status label.
    #[serde(default)]
    pub remote_status: Option<String>,
    /// Synchronization boundary mode (defaults to `link_only`).
    #[serde(default)]
    pub sync_mode: ExternalSyncMode,
}

/// Request payload for `POST /api/v1/inbox/capture`.
#[derive(Debug, Clone, Deserialize)]
pub struct InboxCaptureRequest {
    /// Task title (with optional inline shorthand tokens when `parse_tokens` is true).
    pub title: String,
    /// Optional Markdown notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Whether to parse shorthand tokens (`#tag`, `~15m`, `@project`, `!deadline`, `tomorrow`, etc.).
    #[serde(default = "default_true")]
    pub parse_tokens: bool,
    /// Optional checklist item texts created alongside the task.
    #[serde(default)]
    pub checklist: Vec<String>,
    /// Optional validated `http://`/`https://` source URL.
    #[serde(default)]
    pub source_url: Option<String>,
    /// Optional typed ExternalRef to link with the captured task.
    #[serde(default)]
    pub external_ref: Option<CaptureExternalRefInput>,
    /// Optional tag names (resolved case-insensitively or created automatically).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Optional natural-language schedule (`today`, `tomorrow`, `tonight`, `someday`, `2026-12-01`).
    #[serde(default)]
    pub when: Option<String>,
    /// Optional explicit "This Evening" intent flag (used by `apps/clipper`).
    #[serde(default)]
    pub evening: Option<bool>,
    /// Optional hard calendar deadline (`YYYY-MM-DD` or natural date).
    #[serde(default)]
    pub deadline: Option<String>,
    /// Optional effort estimate in minutes (accepts `estimate_minutes` alias from `apps/clipper`).
    #[serde(default, alias = "estimate_minutes")]
    pub effort_minutes: Option<u16>,
    /// Optional target Project UUID.
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    /// Optional target Project name (case-insensitive lookup; used by `apps/clipper`).
    #[serde(default)]
    pub project: Option<String>,
    /// Optional UTC offset in minutes for resolving natural dates like `today`/`tomorrow`.
    #[serde(default)]
    pub utc_offset_minutes: Option<i32>,
    /// Optional client source tag (e.g. `"web-clipper"`, `"cli"`).
    #[serde(default)]
    pub source: Option<String>,
}

/// Response returned by `POST /api/v1/inbox/capture` (`201 Created`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxCaptureResponse {
    /// Convenience top-level task identifier (compatible with `apps/clipper`).
    pub task_id: TaskId,
    /// Materialized created task.
    pub task: Task,
    /// Canonical operation IDs accepted into the sync op-log.
    pub op_ids: Vec<OpId>,
    /// Authoritative server sequence number after persisting this capture.
    pub server_seq: u64,
}

/// Query parameters for `GET /api/v1/tasks`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListTasksQuery {
    /// Optional smart view filter (`inbox`, `today`, `upcoming`, `anytime`, `someday`, `logbook`, `trash`).
    #[serde(default)]
    pub view: Option<String>,
    /// Optional direct tag UUID filter.
    #[serde(default)]
    pub tag_id: Option<TagId>,
    /// Include trashed tasks when no `view` is specified (default `false`).
    #[serde(default)]
    pub include_trashed: bool,
    /// Optional UTC offset in minutes for view date evaluation.
    #[serde(default)]
    pub utc_offset_minutes: Option<i32>,
}

/// Request payload for `POST /api/v1/tasks`.
#[derive(Debug, Clone, Deserialize)]
pub struct TaskWriteRequest {
    /// Task title (must be non-empty).
    pub title: String,
    /// Optional Markdown notes.
    #[serde(default)]
    pub notes: String,
    /// Optional processing state (defaults to `processed` when `parent` is set, else `inbox`).
    #[serde(default)]
    pub processing: Option<ProcessingState>,
    /// Optional structural parent (`Area` or `Project` + optional `Heading`).
    #[serde(default)]
    pub parent: Option<TaskParent>,
    /// Optional hard calendar deadline.
    #[serde(default)]
    pub deadline: Option<CalendarDate>,
    /// Optional effort estimate in minutes.
    #[serde(default)]
    pub effort_minutes: Option<u16>,
    /// Optional assignee user ID.
    #[serde(default)]
    pub assignee_id: Option<UserId>,
    /// Optional source URL.
    #[serde(default)]
    pub source_url: Option<String>,
    /// Initial direct tag IDs.
    #[serde(default)]
    pub tag_ids: Vec<TagId>,
}

/// Partial update payload for `PATCH /api/v1/tasks/{id}`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TaskPatchRequest {
    /// Updated task title.
    #[serde(default)]
    pub title: Option<String>,
    /// Updated Markdown notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Updated processing state (`inbox` or `processed`).
    #[serde(default)]
    pub processing: Option<ProcessingState>,
    /// Updated structural parent (`null` clears parent).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub parent: Option<Option<TaskParent>>,
    /// Updated hard deadline (`null` clears deadline).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub deadline: Option<Option<CalendarDate>>,
    /// Updated effort estimate (`null` clears effort).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub effort_minutes: Option<Option<u16>>,
    /// Updated assignee (`null` clears assignee).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub assignee_id: Option<Option<UserId>>,
    /// Updated source URL (`null` clears URL).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub source_url: Option<Option<String>>,
    /// Updated lifecycle state (`open`, `completed`, `canceled`).
    #[serde(default)]
    pub lifecycle: Option<LifecycleState>,
    /// Replacement direct tag ID list.
    #[serde(default)]
    pub tag_ids: Option<Vec<TagId>>,
}

/// Request payload for `POST /api/v1/tasks/{id}/move`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TaskMoveRequest {
    /// New structural parent (`null` moves task to no parent).
    #[serde(default)]
    pub parent: Option<TaskParent>,
    /// Target processing state (defaults to `processed` if `parent` is `Some`, else preserves or `processed`).
    #[serde(default)]
    pub processing: Option<ProcessingState>,
}

/// Request payload for `PUT /api/v1/tasks/{id}/plan`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TaskPlanRequest {
    /// Explicit planning bucket (`active`, `someday`, or `{ "scheduled": "YYYY-MM-DD" }`).
    #[serde(default)]
    pub planning: Option<PlanningBucket>,
    /// Optional natural-language `when` convenience string (used if `planning` is omitted).
    #[serde(default)]
    pub when: Option<String>,
    /// Whether this task is flagged for "This Evening".
    #[serde(default)]
    pub evening_intent: bool,
    /// Optional manual Today order key (`null` clears).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub today_order: Option<Option<OrderKey>>,
    /// Optional UTC offset in minutes when parsing `when`.
    #[serde(default)]
    pub utc_offset_minutes: Option<i32>,
}

/// Query parameters for `GET /api/v1/projects`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListProjectsQuery {
    /// Include trashed projects (default `false`).
    #[serde(default)]
    pub include_trashed: bool,
}

/// Request payload for `POST /api/v1/projects`.
#[derive(Debug, Clone, Deserialize)]
pub struct ProjectWriteRequest {
    /// Project title.
    pub title: String,
    /// Optional Markdown notes.
    #[serde(default)]
    pub notes: String,
    /// Optional parent Area ID.
    #[serde(default)]
    pub area_id: Option<AreaId>,
    /// Initial planning bucket (defaults to `active`).
    #[serde(default)]
    pub planning: PlanningBucket,
    /// Optional hard calendar deadline.
    #[serde(default)]
    pub deadline: Option<CalendarDate>,
    /// Initial direct tag IDs.
    #[serde(default)]
    pub tag_ids: Vec<TagId>,
}

/// Partial update payload for `PATCH /api/v1/projects/{id}`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProjectPatchRequest {
    /// Updated project title.
    #[serde(default)]
    pub title: Option<String>,
    /// Updated Markdown notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Updated parent Area ID (`null` removes from area).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub area_id: Option<Option<AreaId>>,
    /// Updated planning bucket.
    #[serde(default)]
    pub planning: Option<PlanningBucket>,
    /// Updated deadline (`null` clears deadline).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub deadline: Option<Option<CalendarDate>>,
    /// Updated "This Evening" flag.
    #[serde(default)]
    pub evening_intent: Option<bool>,
    /// Replacement direct tag ID list.
    #[serde(default)]
    pub tag_ids: Option<Vec<TagId>>,
    /// Optional lifecycle transition (`completed` calls `CompleteProject`).
    #[serde(default)]
    pub lifecycle: Option<LifecycleState>,
}

/// Request payload for `POST /api/v1/areas`.
#[derive(Debug, Clone, Deserialize)]
pub struct AreaWriteRequest {
    /// Area display name.
    pub name: String,
    /// Initial direct tag IDs.
    #[serde(default)]
    pub tag_ids: Vec<TagId>,
}

/// Partial update payload for `PATCH /api/v1/areas/{id}`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AreaPatchRequest {
    /// Updated Area name.
    #[serde(default)]
    pub name: Option<String>,
    /// Replacement direct tag ID list.
    #[serde(default)]
    pub tag_ids: Option<Vec<TagId>>,
}

/// Query parameters for `GET /api/v1/headings`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListHeadingsQuery {
    /// Optional owning project UUID filter.
    #[serde(default)]
    pub project_id: Option<ProjectId>,
}

/// Request payload for `POST /api/v1/headings`.
#[derive(Debug, Clone, Deserialize)]
pub struct HeadingWriteRequest {
    /// Owning project UUID.
    pub project_id: ProjectId,
    /// Heading title.
    pub title: String,
}

/// Partial update payload for `PATCH /api/v1/headings/{id}`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HeadingPatchRequest {
    /// Updated heading title.
    #[serde(default)]
    pub title: Option<String>,
    /// When set to a non-null timestamp, archives the heading; when `null`, unarchives it.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub archived_at: Option<Option<i64>>,
}

/// Request payload for `POST /api/v1/tags`.
#[derive(Debug, Clone, Deserialize)]
pub struct TagWriteRequest {
    /// Tag display name.
    pub name: String,
    /// Optional parent tag UUID.
    #[serde(default)]
    pub parent_id: Option<TagId>,
    /// Optional keyboard shortcut slot (`1..=9`).
    #[serde(default)]
    pub shortcut_slot: Option<u8>,
}

/// Partial update payload for `PATCH /api/v1/tags/{id}`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TagPatchRequest {
    /// Updated tag display name.
    #[serde(default)]
    pub name: Option<String>,
    /// Updated parent tag UUID (`null` promotes to top-level).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub parent_id: Option<Option<TagId>>,
    /// Updated keyboard shortcut slot (`null` clears).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub shortcut_slot: Option<Option<u8>>,
}

/// Query parameters for `GET /api/v1/views/{view}`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct EvaluateViewQuery {
    /// Optional explicit local calendar date (`YYYY-MM-DD`).
    #[serde(default)]
    pub date: Option<CalendarDate>,
    /// Optional UTC offset in minutes (default `0`).
    #[serde(default)]
    pub utc_offset_minutes: i32,
    /// Group Today view by parent Project/Area.
    #[serde(default)]
    pub group_today_by_project: bool,
    /// Optional comma-separated tag UUIDs for multi-tag AND filtering.
    #[serde(default)]
    pub tag_ids: Option<String>,
    /// Optional single tag UUID filter.
    #[serde(default)]
    pub tag_id: Option<TagId>,
    /// Optional Logbook lifecycle filter (`all`, `completed`, `canceled`).
    #[serde(default)]
    pub logbook_filter: LogbookFilter,
}

/// Query parameters for `GET /api/v1/search`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SearchQueryParams {
    /// Free-text search query.
    #[serde(default)]
    pub q: String,
    /// Stage 2 Deep Search (`true`) vs Stage 1 Quick Find (`false`, default).
    #[serde(default)]
    pub deep: bool,
    /// Include Logbook items when `deep=true` (defaults to `true` when `deep=true`).
    #[serde(default)]
    pub include_logbook: Option<bool>,
    /// Optional scoped Command Palette tab (`all`, `lists_and_projects`, `todos`, `tags`, `commands`).
    #[serde(default)]
    pub tab: CommandPaletteTab,
    /// Optional comma-separated tag UUIDs for multi-tag AND filtering.
    #[serde(default)]
    pub tag_ids: Option<String>,
    /// Optional maximum result count.
    #[serde(default)]
    pub limit: Option<usize>,
}

// ============================================================================
// Router Assembly
// ============================================================================

/// Builds the complete `/api/v1/*` REST API sub-router.
pub fn api_router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/inbox/capture", post(inbox_capture_handler))
        .route(
            "/api/v1/tasks",
            get(list_tasks_handler).post(create_task_handler),
        )
        .route(
            "/api/v1/tasks/{id}",
            get(get_task_handler)
                .patch(patch_task_handler)
                .delete(delete_task_handler),
        )
        .route("/api/v1/tasks/{id}/complete", post(complete_task_handler))
        .route("/api/v1/tasks/{id}/reopen", post(reopen_task_handler))
        .route("/api/v1/tasks/{id}/move", post(move_task_handler))
        .route("/api/v1/tasks/{id}/plan", put(put_task_plan_handler))
        .route(
            "/api/v1/projects",
            get(list_projects_handler).post(create_project_handler),
        )
        .route(
            "/api/v1/projects/{id}",
            get(get_project_handler)
                .patch(patch_project_handler)
                .delete(delete_project_handler),
        )
        .route(
            "/api/v1/areas",
            get(list_areas_handler).post(create_area_handler),
        )
        .route(
            "/api/v1/areas/{id}",
            get(get_area_handler)
                .patch(patch_area_handler)
                .delete(delete_area_handler),
        )
        .route(
            "/api/v1/headings",
            get(list_headings_handler).post(create_heading_handler),
        )
        .route(
            "/api/v1/headings/{id}",
            patch(patch_heading_handler).delete(delete_heading_handler),
        )
        .route(
            "/api/v1/tags",
            get(list_tags_handler).post(create_tag_handler),
        )
        .route(
            "/api/v1/tags/{id}",
            patch(patch_tag_handler).delete(delete_tag_handler),
        )
        .route("/api/v1/views/{view}", get(evaluate_view_handler))
        .route("/api/v1/search", get(search_handler))
        .route("/api/v1/openapi.json", get(openapi_json_handler))
        .route("/api/v1/docs", get(api_docs_handler))
}

// ============================================================================
// Handlers: Inbox Capture
// ============================================================================

async fn inbox_capture_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    headers: HeaderMap,
    Json(req): Json<InboxCaptureRequest>,
) -> Result<Response, ApiError> {
    auth.require_any_scope(&[Scope::CaptureInbox, Scope::WriteTasks])?;

    let idem_scope = extract_idempotency_key(&headers)?
        .map(|key| IdempotencyScopeKey::new(auth.user_id, "POST", "/api/v1/inbox/capture", key));
    if let Some(ref scope_key) = idem_scope
        && let Some(cached) = state.api.idempotency.get(scope_key)
    {
        return Ok(cached.into_response());
    }

    let raw_title = req.title.trim();
    if raw_title.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_title",
            "title must not be empty",
        ));
    }

    let source_url = match req
        .source_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(validate_http_url(raw, "source_url")?),
        None => None,
    };

    let local_today = utc_today(req.utc_offset_minutes.unwrap_or(0));

    // Load user's projects (for @project / project-name matching) and existing tags.
    let owned_projects = state
        .repo
        .list_projects_by_owner(auth.user_id, false)
        .await?;
    let known_projects: Vec<ProjectRef> = owned_projects
        .iter()
        .map(|p| ProjectRef {
            id: p.id,
            title: p.title.clone(),
        })
        .collect();

    let parsed = if req.parse_tokens {
        Some(finalize_capture_tokens(
            raw_title,
            local_today,
            &known_projects,
        ))
    } else {
        None
    };

    let final_title = match parsed.as_ref() {
        Some(p) if !p.clean_title.trim().is_empty() => p.clean_title.trim().to_string(),
        _ => raw_title.to_string(),
    };

    // Merge tags from parsed tokens and explicit `req.tags` (case-insensitive dedup).
    let mut tag_names: Vec<String> = Vec::new();
    if let Some(ref p) = parsed {
        for name in &p.tags {
            let t = name.trim();
            if !t.is_empty() && !tag_names.iter().any(|e| e.eq_ignore_ascii_case(t)) {
                tag_names.push(t.to_string());
            }
        }
    }
    for name in &req.tags {
        let t = name.trim().trim_start_matches('#');
        if !t.is_empty() && !tag_names.iter().any(|e| e.eq_ignore_ascii_case(t)) {
            tag_names.push(t.to_string());
        }
    }

    // Resolve existing user tags or queue `UpsertTag` ops for missing ones.
    let existing_tags = state.repo.list_tags_by_owner(auth.user_id).await?;
    let existing_by_lower: HashMap<String, TagId> = existing_tags
        .into_iter()
        .map(|t| (t.name.to_lowercase(), t.id))
        .collect();

    let mut actions: Vec<DomainAction> = Vec::new();
    let mut resolved_tag_ids: Vec<TagId> = Vec::new();
    for name in tag_names {
        let lower = name.to_lowercase();
        if let Some(&tid) = existing_by_lower.get(&lower) {
            resolved_tag_ids.push(tid);
        } else {
            let tid = TagId::new();
            actions.push(DomainAction::UpsertTag {
                tag_id: tid,
                name,
                parent_id: None,
                shortcut_slot: None,
            });
            resolved_tag_ids.push(tid);
        }
    }

    let effort_minutes = req
        .effort_minutes
        .or_else(|| parsed.as_ref().and_then(|p| p.effort_minutes));

    let explicit_deadline = match req
        .deadline
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let d = CalendarDate::from_str(raw)
                .ok()
                .or_else(|| parse_natural_calendar_date(raw, local_today))
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_deadline",
                        format!("could not parse deadline '{raw}'"),
                    )
                })?;
            Some(d)
        }
        None => None,
    };
    let deadline = explicit_deadline.or_else(|| parsed.as_ref().and_then(|p| p.deadline));

    let named_project_id = req
        .project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|name| {
            known_projects
                .iter()
                .find(|p| p.title.eq_ignore_ascii_case(name))
                .map(|p| p.id)
        });
    let resolved_project_id = req
        .project_id
        .or(named_project_id)
        .or_else(|| parsed.as_ref().and_then(|p| p.project_id));

    let parent = resolved_project_id.map(|project_id| TaskParent::Project {
        project_id,
        heading_id: None,
    });
    let processing = if parent.is_some() {
        ProcessingState::Processed
    } else {
        ProcessingState::Inbox
    };

    let explicit_when = match req.when.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let w = parse_natural_date(raw, local_today).ok_or_else(|| {
                ApiError::bad_request(
                    "invalid_when",
                    format!("could not parse schedule expression '{raw}'"),
                )
            })?;
            Some(w)
        }
        None => None,
    };
    let mut resolved_when = explicit_when.or_else(|| parsed.as_ref().and_then(|p| p.when.clone()));
    if req.evening == Some(true) {
        match resolved_when.as_mut() {
            Some(w) => {
                if !matches!(w.planning, PlanningBucket::Scheduled(_)) {
                    w.planning = PlanningBucket::Scheduled(local_today);
                }
                w.evening_intent = true;
            }
            None => {
                resolved_when = Some(opending_core::parser::ParsedWhen {
                    planning: PlanningBucket::Scheduled(local_today),
                    evening_intent: true,
                    reminder_time: None,
                });
            }
        }
    }

    let task_id = TaskId::new();
    actions.push(DomainAction::CreateTask {
        task_id,
        title: final_title,
        notes: req.notes.unwrap_or_default(),
        processing,
        parent,
        deadline,
        effort_minutes,
        assignee_id: None,
        source_url,
        tag_ids: resolved_tag_ids,
    });

    if let Some(when) = resolved_when {
        actions.push(DomainAction::AssignPersonalPlan {
            user_id: auth.user_id,
            task_id,
            planning: when.planning,
            evening_intent: when.evening_intent,
            today_order: FieldPatch::Unchanged,
        });
        if let Some(time) = when.reminder_time {
            let tz = IanaTz::new("UTC").expect("UTC is a valid IANA timezone");
            actions.push(DomainAction::UpsertReminder {
                reminder_id: ReminderId::new(),
                task_id,
                time,
                timezone: tz,
            });
        }
    }

    for item in req.checklist {
        let trimmed = item.trim();
        if !trimmed.is_empty() {
            actions.push(DomainAction::UpsertChecklistItem {
                item_id: ChecklistItemId::new(),
                task_id,
                text: trimmed.to_string(),
                completed: false,
            });
        }
    }

    if let Some(ext) = req.external_ref {
        let provider = ext.provider.trim();
        let external_id = ext.external_id.trim();
        if provider.is_empty() || external_id.is_empty() {
            return Err(ApiError::bad_request(
                "invalid_external_ref",
                "external_ref.provider and external_ref.external_id must not be empty",
            ));
        }
        let external_url = validate_http_url(&ext.external_url, "external_ref.external_url")?;
        actions.push(DomainAction::UpsertExternalRef {
            external_ref_id: ExternalRefId::new(),
            task_id,
            provider: provider.to_string(),
            external_id: external_id.to_string(),
            external_url,
            remote_status: ext.remote_status,
            sync_mode: ext.sync_mode,
        });
    }

    // `capture_inbox`-scoped PATs are authorized exclusively for this endpoint; delegate
    // the validated inbox-capture op batch through `SyncService::push` with `WriteTasks`
    // while keeping `auth.user_id`, `actor_type`, and `forbid_hard_delete` intact.
    let mut push_auth = auth.clone();
    push_auth.scopes.insert(Scope::WriteTasks);
    let (op_ids, push_resp) = push_actions(&state, &push_auth, actions).await?;

    let task =
        state.repo.get_task(task_id).await?.ok_or_else(|| {
            ApiError::Internal("captured task missing after sync push".to_string())
        })?;

    let body = InboxCaptureResponse {
        task_id: task.id,
        task,
        op_ids,
        server_seq: push_resp.latest_seq,
    };

    let bytes = serde_json::to_vec(&body).map_err(|err| {
        ApiError::Internal(format!("failed to serialize capture response: {err}"))
    })?;
    let cached = CachedIdempotentResponse::json(StatusCode::CREATED, bytes);
    if let Some(scope_key) = idem_scope {
        state.api.idempotency.insert(scope_key, cached.clone());
    }
    Ok(cached.into_response())
}

// ============================================================================
// Handlers: Tasks
// ============================================================================

async fn list_tasks_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(query): Query<ListTasksQuery>,
) -> Result<Json<ItemsResponse<Task>>, ApiError> {
    auth.require_scope(Scope::Read)?;
    let snap = state.sync.snapshot(&auth).await?;

    if let Some(raw_view) = query.view.as_deref() {
        let kind = parse_view_kind(raw_view)?;
        let local_today = utc_today(query.utc_offset_minutes.unwrap_or(0));
        let mut view_query = ViewQuery::new(kind);
        view_query.utc_offset_minutes = query.utc_offset_minutes.unwrap_or(0);
        if let Some(tid) = query.tag_id {
            view_query = view_query.with_tags(vec![tid]);
        }
        let workspace = workspace_state_from_snapshot(snap.to_core_snapshot());
        let evaluated = evaluate_view(&workspace, auth.user_id, view_query, local_today);
        let ids = extract_task_ids_from_view(&evaluated);
        let items: Vec<Task> = ids
            .into_iter()
            .filter_map(|id| workspace.tasks.get(&id).cloned())
            .collect();
        return Ok(Json(ItemsResponse { items }));
    }

    let items: Vec<Task> = snap
        .entities
        .tasks
        .into_iter()
        .filter(|t| query.include_trashed || !t.is_trashed())
        .filter(|t| query.tag_id.is_none_or(|tid| t.tag_ids.contains(&tid)))
        .collect();
    Ok(Json(ItemsResponse { items }))
}

async fn create_task_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    headers: HeaderMap,
    Json(req): Json<TaskWriteRequest>,
) -> Result<Response, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;

    let idem_scope = extract_idempotency_key(&headers)?
        .map(|key| IdempotencyScopeKey::new(auth.user_id, "POST", "/api/v1/tasks", key));
    if let Some(ref scope_key) = idem_scope
        && let Some(cached) = state.api.idempotency.get(scope_key)
    {
        return Ok(cached.into_response());
    }

    let title = req.title.trim();
    if title.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_title",
            "task title must not be empty",
        ));
    }

    let source_url = match req
        .source_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(validate_http_url(raw, "source_url")?),
        None => None,
    };

    let processing = req.processing.unwrap_or_else(|| {
        if req.parent.is_some() {
            ProcessingState::Processed
        } else {
            ProcessingState::Inbox
        }
    });

    let task_id = TaskId::new();
    let action = DomainAction::CreateTask {
        task_id,
        title: title.to_string(),
        notes: req.notes,
        processing,
        parent: req.parent,
        deadline: req.deadline,
        effort_minutes: req.effort_minutes,
        assignee_id: req.assignee_id,
        source_url,
        tag_ids: req.tag_ids,
    };

    let _ = push_actions(&state, &auth, vec![action]).await?;
    let task =
        state.repo.get_task(task_id).await?.ok_or_else(|| {
            ApiError::Internal("created task missing after sync push".to_string())
        })?;

    let bytes = serde_json::to_vec(&task)
        .map_err(|err| ApiError::Internal(format!("failed to serialize task: {err}")))?;
    let cached = CachedIdempotentResponse::json(StatusCode::CREATED, bytes);
    if let Some(scope_key) = idem_scope {
        state.api.idempotency.insert(scope_key, cached.clone());
    }
    Ok(cached.into_response())
}

async fn get_task_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(task_id): Path<TaskId>,
) -> Result<Json<Task>, ApiError> {
    auth.require_scope(Scope::Read)?;
    let Some(task) = state.repo.get_task(task_id).await? else {
        return Err(ApiError::not_found("not_found", "task not found"));
    };
    if !state
        .sync
        .acl()
        .can_read(auth.user_id, EntityRef::Task(task_id))
        .await?
    {
        return Err(ApiError::not_found("not_found", "task not found"));
    }
    Ok(Json(task))
}

async fn patch_task_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(task_id): Path<TaskId>,
    Json(req): Json<TaskPatchRequest>,
) -> Result<Json<Task>, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    let Some(existing) = state.repo.get_task(task_id).await? else {
        return Err(ApiError::not_found("not_found", "task not found"));
    };
    if !state
        .sync
        .acl()
        .can_read(auth.user_id, EntityRef::Task(task_id))
        .await?
    {
        return Err(ApiError::not_found("not_found", "task not found"));
    }

    let source_url_patch = match req.source_url {
        None => FieldPatch::Unchanged,
        Some(None) => FieldPatch::Clear,
        Some(Some(raw)) => {
            if raw.trim().is_empty() {
                FieldPatch::Clear
            } else {
                FieldPatch::Set(validate_http_url(&raw, "source_url")?)
            }
        }
    };
    let assignee_patch = double_opt_to_patch(req.assignee_id);

    let mut actions = Vec::new();
    if req.title.is_some()
        || req.notes.is_some()
        || !matches!(assignee_patch, FieldPatch::Unchanged)
        || !matches!(source_url_patch, FieldPatch::Unchanged)
    {
        actions.push(DomainAction::UpdateTaskContent {
            task_id,
            title: req.title,
            notes: req.notes,
            assignee_id: assignee_patch,
            source_url: source_url_patch,
        });
    }

    if let Some(deadline_opt) = req.deadline {
        actions.push(DomainAction::AssignDeadline {
            task_id,
            deadline: deadline_opt,
        });
    }

    if let Some(effort_opt) = req.effort_minutes {
        actions.push(DomainAction::SetEffort {
            task_id,
            effort_minutes: effort_opt,
        });
    }

    if req.parent.is_some() || req.processing.is_some() {
        let new_parent = match req.parent {
            Some(p) => p,
            None => existing.parent,
        };
        let new_processing = req.processing.unwrap_or_else(|| {
            if new_parent.is_some() {
                ProcessingState::Processed
            } else {
                existing.processing
            }
        });
        actions.push(DomainAction::MoveTask {
            task_id,
            parent: new_parent,
            processing: new_processing,
        });
    }

    if let Some(lifecycle) = req.lifecycle {
        match lifecycle {
            LifecycleState::Open => actions.push(DomainAction::ReopenTask { task_id }),
            LifecycleState::Completed { .. } => actions.push(DomainAction::CompleteTask {
                task_id,
                completed_by: auth.user_id,
            }),
            LifecycleState::Canceled { .. } => actions.push(DomainAction::CancelTask { task_id }),
        }
    }

    if let Some(tag_ids) = req.tag_ids {
        actions.push(DomainAction::SetItemTags {
            target: TagTarget::Task(task_id),
            tag_ids,
        });
    }

    if !actions.is_empty() {
        let _ = push_actions(&state, &auth, actions).await?;
    }

    let updated = state
        .repo
        .get_task(task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("not_found", "task not found"))?;
    Ok(Json(updated))
}

async fn delete_task_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(task_id): Path<TaskId>,
) -> Result<StatusCode, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    if state.repo.get_task(task_id).await?.is_none()
        || !state
            .sync
            .acl()
            .can_read(auth.user_id, EntityRef::Task(task_id))
            .await?
    {
        return Err(ApiError::not_found("not_found", "task not found"));
    }

    // STRICT INVARIANT: DELETE /api/v1/tasks/{id} ALWAYS soft-trashes via DomainAction::TrashTask.
    let _ = push_actions(&state, &auth, vec![DomainAction::TrashTask { task_id }]).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn complete_task_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(task_id): Path<TaskId>,
) -> Result<Json<Task>, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    if state.repo.get_task(task_id).await?.is_none()
        || !state
            .sync
            .acl()
            .can_read(auth.user_id, EntityRef::Task(task_id))
            .await?
    {
        return Err(ApiError::not_found("not_found", "task not found"));
    }

    let _ = push_actions(
        &state,
        &auth,
        vec![DomainAction::CompleteTask {
            task_id,
            completed_by: auth.user_id,
        }],
    )
    .await?;

    let updated = state
        .repo
        .get_task(task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("not_found", "task not found"))?;
    Ok(Json(updated))
}

async fn reopen_task_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(task_id): Path<TaskId>,
) -> Result<Json<Task>, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    if state.repo.get_task(task_id).await?.is_none()
        || !state
            .sync
            .acl()
            .can_read(auth.user_id, EntityRef::Task(task_id))
            .await?
    {
        return Err(ApiError::not_found("not_found", "task not found"));
    }

    let _ = push_actions(&state, &auth, vec![DomainAction::ReopenTask { task_id }]).await?;

    let updated = state
        .repo
        .get_task(task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("not_found", "task not found"))?;
    Ok(Json(updated))
}

async fn move_task_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(task_id): Path<TaskId>,
    Json(req): Json<TaskMoveRequest>,
) -> Result<Json<Task>, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    let Some(existing) = state.repo.get_task(task_id).await? else {
        return Err(ApiError::not_found("not_found", "task not found"));
    };
    if !state
        .sync
        .acl()
        .can_read(auth.user_id, EntityRef::Task(task_id))
        .await?
    {
        return Err(ApiError::not_found("not_found", "task not found"));
    }

    let processing = req.processing.unwrap_or_else(|| {
        if req.parent.is_some() {
            ProcessingState::Processed
        } else {
            existing.processing
        }
    });

    let _ = push_actions(
        &state,
        &auth,
        vec![DomainAction::MoveTask {
            task_id,
            parent: req.parent,
            processing,
        }],
    )
    .await?;

    let updated = state
        .repo
        .get_task(task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("not_found", "task not found"))?;
    Ok(Json(updated))
}

async fn put_task_plan_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(task_id): Path<TaskId>,
    Json(req): Json<TaskPlanRequest>,
) -> Result<Json<UserTaskPlan>, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    if state.repo.get_task(task_id).await?.is_none()
        || !state
            .sync
            .acl()
            .can_read(auth.user_id, EntityRef::Task(task_id))
            .await?
    {
        return Err(ApiError::not_found("not_found", "task not found"));
    }

    let local_today = utc_today(req.utc_offset_minutes.unwrap_or(0));
    let (planning, evening_intent) = if let Some(bucket) = req.planning {
        (bucket, req.evening_intent)
    } else if let Some(raw_when) = req.when.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = parse_natural_date(raw_when, local_today).ok_or_else(|| {
            ApiError::bad_request(
                "invalid_when",
                format!("could not parse planning expression '{raw_when}'"),
            )
        })?;
        (parsed.planning, req.evening_intent || parsed.evening_intent)
    } else {
        return Err(ApiError::bad_request(
            "missing_planning",
            "either 'planning' or 'when' must be provided",
        ));
    };

    let today_order = double_opt_to_patch(req.today_order);
    let _ = push_actions(
        &state,
        &auth,
        vec![DomainAction::AssignPersonalPlan {
            user_id: auth.user_id,
            task_id,
            planning,
            evening_intent,
            today_order,
        }],
    )
    .await?;

    let plan = state
        .repo
        .get_user_task_plan(auth.user_id, task_id)
        .await?
        .ok_or_else(|| ApiError::Internal("personal task plan missing after sync push".into()))?;
    Ok(Json(plan))
}

// ============================================================================
// Handlers: Projects
// ============================================================================

async fn list_projects_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(query): Query<ListProjectsQuery>,
) -> Result<Json<ItemsResponse<Project>>, ApiError> {
    auth.require_scope(Scope::Read)?;
    let snap = state.sync.snapshot(&auth).await?;
    let items: Vec<Project> = snap
        .entities
        .projects
        .into_iter()
        .filter(|p| query.include_trashed || p.trashed_at.is_none())
        .collect();
    Ok(Json(ItemsResponse { items }))
}

async fn create_project_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<ProjectWriteRequest>,
) -> Result<(StatusCode, Json<Project>), ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    let title = req.title.trim();
    if title.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_title",
            "project title must not be empty",
        ));
    }

    let project_id = ProjectId::new();
    let _ = push_actions(
        &state,
        &auth,
        vec![DomainAction::CreateProject {
            project_id,
            title: title.to_string(),
            notes: req.notes,
            area_id: req.area_id,
            planning: req.planning,
            deadline: req.deadline,
            tag_ids: req.tag_ids,
        }],
    )
    .await?;

    let project = state
        .repo
        .get_project(project_id)
        .await?
        .ok_or_else(|| ApiError::Internal("created project missing after sync push".into()))?;
    Ok((StatusCode::CREATED, Json(project)))
}

async fn get_project_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(project_id): Path<ProjectId>,
) -> Result<Json<Project>, ApiError> {
    auth.require_scope(Scope::Read)?;
    let Some(project) = state.repo.get_project(project_id).await? else {
        return Err(ApiError::not_found("not_found", "project not found"));
    };
    if !state
        .sync
        .acl()
        .can_read(auth.user_id, EntityRef::Project(project_id))
        .await?
    {
        return Err(ApiError::not_found("not_found", "project not found"));
    }
    Ok(Json(project))
}

async fn patch_project_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(project_id): Path<ProjectId>,
    Json(req): Json<ProjectPatchRequest>,
) -> Result<Json<Project>, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    if state.repo.get_project(project_id).await?.is_none()
        || !state
            .sync
            .acl()
            .can_read(auth.user_id, EntityRef::Project(project_id))
            .await?
    {
        return Err(ApiError::not_found("not_found", "project not found"));
    }

    let area_patch = double_opt_to_patch(req.area_id);
    let deadline_patch = double_opt_to_patch(req.deadline);
    let mut actions = Vec::new();

    if req.title.is_some()
        || req.notes.is_some()
        || !matches!(area_patch, FieldPatch::Unchanged)
        || req.planning.is_some()
        || !matches!(deadline_patch, FieldPatch::Unchanged)
        || req.evening_intent.is_some()
    {
        actions.push(DomainAction::UpdateProject {
            project_id,
            title: req.title,
            notes: req.notes,
            area_id: area_patch,
            planning: req.planning,
            deadline: deadline_patch,
            evening_intent: req.evening_intent,
        });
    }

    if let Some(tag_ids) = req.tag_ids {
        actions.push(DomainAction::SetItemTags {
            target: TagTarget::Project(project_id),
            tag_ids,
        });
    }

    if matches!(req.lifecycle, Some(LifecycleState::Completed { .. })) {
        actions.push(DomainAction::CompleteProject { project_id });
    }

    if !actions.is_empty() {
        let _ = push_actions(&state, &auth, actions).await?;
    }

    let updated = state
        .repo
        .get_project(project_id)
        .await?
        .ok_or_else(|| ApiError::not_found("not_found", "project not found"))?;
    Ok(Json(updated))
}

async fn delete_project_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(project_id): Path<ProjectId>,
) -> Result<StatusCode, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    let Some(mut project) = state.repo.get_project(project_id).await? else {
        return Err(ApiError::not_found("not_found", "project not found"));
    };
    if !state
        .sync
        .acl()
        .can_read(auth.user_id, EntityRef::Project(project_id))
        .await?
    {
        return Err(ApiError::not_found("not_found", "project not found"));
    }
    if !state
        .sync
        .acl()
        .can_trash_resource(auth.user_id, ShareScope::Project(project_id))
        .await?
    {
        return Err(ApiError::forbidden(
            "permission_denied",
            "only a project owner may trash a project",
        ));
    }

    // Soft-trash non-trashed child tasks through SyncService::push so OpLog + WS fan-out run.
    let child_tasks = state
        .repo
        .list_tasks_by_project(project_id, None, false)
        .await?;
    let trash_ops: Vec<DomainAction> = child_tasks
        .into_iter()
        .filter(|t| !t.is_trashed())
        .map(|t| DomainAction::TrashTask { task_id: t.id })
        .collect();
    if !trash_ops.is_empty() {
        let _ = push_actions(&state, &auth, trash_ops).await?;
    }

    // Soft-trash the project container itself (`DomainAction` has no `TrashProject` variant).
    let now = now_timestamp();
    if project.trashed_at.is_none() {
        project.trashed_at = Some(now);
    }
    project.updated_by = auth.user_id;
    project.updated_at = now;
    state
        .repo
        .upsert_project(project.created_by, &project)
        .await?;

    Ok(StatusCode::NO_CONTENT)
}

// ============================================================================
// Handlers: Areas
// ============================================================================

async fn list_areas_handler(
    State(state): State<AppState>,
    auth: AuthContext,
) -> Result<Json<ItemsResponse<Area>>, ApiError> {
    auth.require_scope(Scope::Read)?;
    let snap = state.sync.snapshot(&auth).await?;
    Ok(Json(ItemsResponse {
        items: snap.entities.areas,
    }))
}

async fn create_area_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<AreaWriteRequest>,
) -> Result<(StatusCode, Json<Area>), ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_name",
            "area name must not be empty",
        ));
    }

    let area_id = AreaId::new();
    let _ = push_actions(
        &state,
        &auth,
        vec![DomainAction::CreateArea {
            area_id,
            name: name.to_string(),
            tag_ids: req.tag_ids,
        }],
    )
    .await?;

    let area = state
        .repo
        .get_area(area_id)
        .await?
        .ok_or_else(|| ApiError::Internal("created area missing after sync push".into()))?;
    Ok((StatusCode::CREATED, Json(area)))
}

async fn get_area_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(area_id): Path<AreaId>,
) -> Result<Json<Area>, ApiError> {
    auth.require_scope(Scope::Read)?;
    let Some(area) = state.repo.get_area(area_id).await? else {
        return Err(ApiError::not_found("not_found", "area not found"));
    };
    if !state
        .sync
        .acl()
        .can_read(auth.user_id, EntityRef::Area(area_id))
        .await?
    {
        return Err(ApiError::not_found("not_found", "area not found"));
    }
    Ok(Json(area))
}

async fn patch_area_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(area_id): Path<AreaId>,
    Json(req): Json<AreaPatchRequest>,
) -> Result<Json<Area>, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    if state.repo.get_area(area_id).await?.is_none()
        || !state
            .sync
            .acl()
            .can_read(auth.user_id, EntityRef::Area(area_id))
            .await?
    {
        return Err(ApiError::not_found("not_found", "area not found"));
    }

    let mut actions = Vec::new();
    if let Some(name) = req.name {
        actions.push(DomainAction::UpdateArea { area_id, name });
    }
    if let Some(tag_ids) = req.tag_ids {
        actions.push(DomainAction::SetItemTags {
            target: TagTarget::Area(area_id),
            tag_ids,
        });
    }

    if !actions.is_empty() {
        let _ = push_actions(&state, &auth, actions).await?;
    }

    let updated = state
        .repo
        .get_area(area_id)
        .await?
        .ok_or_else(|| ApiError::not_found("not_found", "area not found"))?;
    Ok(Json(updated))
}

async fn delete_area_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(area_id): Path<AreaId>,
) -> Result<StatusCode, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    if state.repo.get_area(area_id).await?.is_none()
        || !state
            .sync
            .acl()
            .can_read(auth.user_id, EntityRef::Area(area_id))
            .await?
    {
        return Err(ApiError::not_found("not_found", "area not found"));
    }
    if !state
        .sync
        .acl()
        .can_trash_resource(auth.user_id, ShareScope::Area(area_id))
        .await?
    {
        return Err(ApiError::forbidden(
            "permission_denied",
            "only an area owner may delete an area",
        ));
    }

    // Detach child projects and child tasks via SyncService::push before deleting the Area.
    let mut read_auth = auth.clone();
    read_auth.scopes.insert(Scope::Read);
    let snap = state.sync.snapshot(&read_auth).await?;

    let mut detach_actions = Vec::new();
    for project in snap.entities.projects {
        if project.area_id == Some(area_id) && project.trashed_at.is_none() {
            detach_actions.push(DomainAction::UpdateProject {
                project_id: project.id,
                title: None,
                notes: None,
                area_id: FieldPatch::Clear,
                planning: None,
                deadline: FieldPatch::Unchanged,
                evening_intent: None,
            });
        }
    }
    for task in snap.entities.tasks {
        if task.parent == Some(TaskParent::Area(area_id)) && !task.is_trashed() {
            detach_actions.push(DomainAction::MoveTask {
                task_id: task.id,
                parent: None,
                processing: task.processing,
            });
        }
    }
    if !detach_actions.is_empty() {
        let _ = push_actions(&state, &auth, detach_actions).await?;
    }

    state.repo.delete_area(area_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ============================================================================
// Handlers: Headings
// ============================================================================

async fn list_headings_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(query): Query<ListHeadingsQuery>,
) -> Result<Json<ItemsResponse<Heading>>, ApiError> {
    auth.require_scope(Scope::Read)?;
    let snap = state.sync.snapshot(&auth).await?;
    let items: Vec<Heading> = snap
        .entities
        .headings
        .into_iter()
        .filter(|h| query.project_id.is_none_or(|pid| h.project_id == pid))
        .collect();
    Ok(Json(ItemsResponse { items }))
}

async fn create_heading_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<HeadingWriteRequest>,
) -> Result<(StatusCode, Json<Heading>), ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    let title = req.title.trim();
    if title.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_title",
            "heading title must not be empty",
        ));
    }

    let heading_id = HeadingId::new();
    let _ = push_actions(
        &state,
        &auth,
        vec![DomainAction::CreateHeading {
            heading_id,
            project_id: req.project_id,
            title: title.to_string(),
        }],
    )
    .await?;

    let heading = state
        .repo
        .get_heading(heading_id)
        .await?
        .ok_or_else(|| ApiError::Internal("created heading missing after sync push".into()))?;
    Ok((StatusCode::CREATED, Json(heading)))
}

async fn patch_heading_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(heading_id): Path<HeadingId>,
    Json(req): Json<HeadingPatchRequest>,
) -> Result<Json<Heading>, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    if state.repo.get_heading(heading_id).await?.is_none()
        || !state
            .sync
            .acl()
            .can_read(auth.user_id, EntityRef::Heading(heading_id))
            .await?
    {
        return Err(ApiError::not_found("not_found", "heading not found"));
    }

    let mut actions = Vec::new();
    if let Some(title) = req.title {
        actions.push(DomainAction::RenameHeading { heading_id, title });
    }
    match req.archived_at {
        Some(Some(_)) => actions.push(DomainAction::ArchiveHeading { heading_id }),
        Some(None) => actions.push(DomainAction::UnarchiveHeading { heading_id }),
        None => {}
    }

    if !actions.is_empty() {
        let _ = push_actions(&state, &auth, actions).await?;
    }

    let updated = state
        .repo
        .get_heading(heading_id)
        .await?
        .ok_or_else(|| ApiError::not_found("not_found", "heading not found"))?;
    Ok(Json(updated))
}

async fn delete_heading_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(heading_id): Path<HeadingId>,
) -> Result<StatusCode, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    if state.repo.get_heading(heading_id).await?.is_none()
        || !state
            .sync
            .acl()
            .can_read(auth.user_id, EntityRef::Heading(heading_id))
            .await?
    {
        return Err(ApiError::not_found("not_found", "heading not found"));
    }

    let _ = push_actions(
        &state,
        &auth,
        vec![DomainAction::ArchiveHeading { heading_id }],
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ============================================================================
// Handlers: Tags
// ============================================================================

async fn list_tags_handler(
    State(state): State<AppState>,
    auth: AuthContext,
) -> Result<Json<ItemsResponse<Tag>>, ApiError> {
    auth.require_scope(Scope::Read)?;
    let snap = state.sync.snapshot(&auth).await?;
    Ok(Json(ItemsResponse {
        items: snap.entities.tags,
    }))
}

async fn create_tag_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<TagWriteRequest>,
) -> Result<(StatusCode, Json<Tag>), ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_name",
            "tag name must not be empty",
        ));
    }

    let tag_id = TagId::new();
    let _ = push_actions(
        &state,
        &auth,
        vec![DomainAction::UpsertTag {
            tag_id,
            name: name.to_string(),
            parent_id: req.parent_id,
            shortcut_slot: req.shortcut_slot,
        }],
    )
    .await?;

    let tag = state
        .repo
        .get_tag(tag_id)
        .await?
        .ok_or_else(|| ApiError::Internal("created tag missing after sync push".into()))?;
    Ok((StatusCode::CREATED, Json(tag)))
}

async fn patch_tag_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(tag_id): Path<TagId>,
    Json(req): Json<TagPatchRequest>,
) -> Result<Json<Tag>, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    let owned_tags = state.repo.list_tags_by_owner(auth.user_id).await?;
    let Some(existing) = owned_tags.into_iter().find(|t| t.id == tag_id) else {
        return Err(ApiError::not_found("not_found", "tag not found"));
    };

    let name = req.name.unwrap_or(existing.name);
    let parent_id = match req.parent_id {
        None => existing.parent_id,
        Some(v) => v,
    };
    let shortcut_slot = match req.shortcut_slot {
        None => existing.shortcut_slot,
        Some(v) => v,
    };

    let _ = push_actions(
        &state,
        &auth,
        vec![DomainAction::UpsertTag {
            tag_id,
            name,
            parent_id,
            shortcut_slot,
        }],
    )
    .await?;

    let updated = state
        .repo
        .get_tag(tag_id)
        .await?
        .ok_or_else(|| ApiError::not_found("not_found", "tag not found"))?;
    Ok(Json(updated))
}

async fn delete_tag_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(tag_id): Path<TagId>,
) -> Result<StatusCode, ApiError> {
    auth.require_scope(Scope::WriteTasks)?;
    let owned_tags = state.repo.list_tags_by_owner(auth.user_id).await?;
    let Some(deleted_tag) = owned_tags.iter().find(|t| t.id == tag_id).cloned() else {
        return Err(ApiError::not_found("not_found", "tag not found"));
    };

    // Strip direct tag associations & reparent child tags via SyncService::push.
    let mut read_auth = auth.clone();
    read_auth.scopes.insert(Scope::Read);
    let snap = state.sync.snapshot(&read_auth).await?;

    let mut actions = Vec::new();
    for task in snap.entities.tasks {
        if !task.is_trashed()
            && task.tag_ids.contains(&tag_id)
            && state
                .sync
                .acl()
                .can_write_shared(auth.user_id, EntityRef::Task(task.id))
                .await?
        {
            let mut next_tags = task.tag_ids;
            next_tags.retain(|id| *id != tag_id);
            actions.push(DomainAction::SetItemTags {
                target: TagTarget::Task(task.id),
                tag_ids: next_tags,
            });
        }
    }
    for project in snap.entities.projects {
        if project.trashed_at.is_none()
            && project.tag_ids.contains(&tag_id)
            && state
                .sync
                .acl()
                .can_write_shared(auth.user_id, EntityRef::Project(project.id))
                .await?
        {
            let mut next_tags = project.tag_ids;
            next_tags.retain(|id| *id != tag_id);
            actions.push(DomainAction::SetItemTags {
                target: TagTarget::Project(project.id),
                tag_ids: next_tags,
            });
        }
    }
    for area in snap.entities.areas {
        if area.tag_ids.contains(&tag_id)
            && state
                .sync
                .acl()
                .can_write_shared(auth.user_id, EntityRef::Area(area.id))
                .await?
        {
            let mut next_tags = area.tag_ids;
            next_tags.retain(|id| *id != tag_id);
            actions.push(DomainAction::SetItemTags {
                target: TagTarget::Area(area.id),
                tag_ids: next_tags,
            });
        }
    }
    for child in owned_tags {
        if child.parent_id == Some(tag_id) {
            actions.push(DomainAction::UpsertTag {
                tag_id: child.id,
                name: child.name,
                parent_id: deleted_tag.parent_id,
                shortcut_slot: child.shortcut_slot,
            });
        }
    }
    if !actions.is_empty() {
        let _ = push_actions(&state, &auth, actions).await?;
    }

    state.repo.delete_tag(tag_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ============================================================================
// Handlers: Views & Search
// ============================================================================

async fn evaluate_view_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(raw_view): Path<String>,
    Query(query): Query<EvaluateViewQuery>,
) -> Result<Json<ViewResult>, ApiError> {
    auth.require_scope(Scope::Read)?;
    let kind = parse_view_kind(&raw_view)?;
    let mut tag_filter = parse_tag_ids_csv(query.tag_ids.as_deref())?;
    if let Some(tid) = query.tag_id
        && !tag_filter.contains(&tid)
    {
        tag_filter.push(tid);
    }

    let local_today = query
        .date
        .unwrap_or_else(|| utc_today(query.utc_offset_minutes));
    let mut view_query = ViewQuery::new(kind)
        .with_tags(tag_filter)
        .with_today_grouped(query.group_today_by_project);
    view_query.logbook_filter = query.logbook_filter;
    view_query.utc_offset_minutes = query.utc_offset_minutes;

    let snap = state.sync.snapshot(&auth).await?;
    let workspace = workspace_state_from_snapshot(snap.to_core_snapshot());
    let result = evaluate_view(&workspace, auth.user_id, view_query, local_today);
    Ok(Json(result))
}

async fn search_handler(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(params): Query<SearchQueryParams>,
) -> Result<Json<SearchResults>, ApiError> {
    auth.require_scope(Scope::Read)?;
    let tag_filter = parse_tag_ids_csv(params.tag_ids.as_deref())?;

    let mode = if params.deep {
        SearchMode::DeepSearch
    } else {
        SearchMode::QuickFind
    };
    let include_logbook = params.include_logbook.unwrap_or(params.deep);
    let search_query = SearchQuery {
        text: params.q,
        mode,
        tab: params.tab,
        include_logbook,
        tag_filter,
        limit: params.limit,
    };

    let snap = state.sync.snapshot(&auth).await?;
    let workspace = workspace_state_from_snapshot(snap.to_core_snapshot());
    let results = search(&workspace, &search_query);
    Ok(Json(results))
}

// ============================================================================
// Handlers: OpenAPI & Docs
// ============================================================================

async fn openapi_json_handler() -> Json<&'static serde_json::Value> {
    Json(openapi_spec())
}

async fn api_docs_handler(State(state): State<AppState>) -> Result<Html<&'static str>, ApiError> {
    if !state.api.enable_docs {
        return Err(ApiError::not_found(
            "api_docs_disabled",
            "API documentation is disabled on this instance",
        ));
    }
    Ok(Html(api_docs_html()))
}
