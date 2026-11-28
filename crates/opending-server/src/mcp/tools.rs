//! Dynamic scope-filtered MCP tools, agent attribution, and absolute hard-delete / admin guardrails.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use opending_core::parser::{ProjectRef, finalize_capture_tokens};
use opending_core::query::visibility::timestamp_to_calendar_date;
use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION, SearchMode};
use opending_core::{
    ActorId, ActorType, AreaId, CalendarDate, ChecklistItemId, CommandPaletteTab, DomainAction,
    FieldPatch, HeadingId, LifecycleState, OpId, PlanningBucket, ProcessingState, ProjectId,
    SearchQuery, TagId, TagTarget, TaskId, TaskParent, UserId, ViewKind, ViewQuery, WorkspaceState,
    evaluate_view_from_snapshot, search,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::auth::crypto::now_timestamp;
use crate::auth::{AuthContext, Scope, ScopeSet};
use crate::mcp::protocol::{McpError, McpToolCallResult, McpToolDefinition};
use crate::sharing::EntityRef;
use crate::sync::{PushRequest, PushResponse};

static MCP_CLIENT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Maximum number of hits returned by `search_tasks`.
const MAX_SEARCH_LIMIT: usize = 200;

/// Default number of hits returned by `search_tasks`.
const DEFAULT_SEARCH_LIMIT: usize = 50;

/// Tool names that are permanently blocked from MCP / AI agent execution under the
/// hard-delete and admin/auth/sharing safety guardrails.
const FORBIDDEN_HARD_DELETE_TOOLS: &[&str] = &[
    "purge_trashed",
    "purge_task",
    "purge_project",
    "empty_trash",
    "hard_delete",
    "hard_delete_task",
    "hard_delete_project",
    "delete_permanently",
    "permanently_delete",
];

/// Tool names corresponding to auth/PAT/admin/sharing mutations that are never exposed via MCP.
const FORBIDDEN_ADMIN_AND_SHARING_TOOLS: &[&str] = &[
    "create_token",
    "mint_token",
    "revoke_token",
    "delete_token",
    "list_tokens",
    "create_user",
    "delete_user",
    "update_user",
    "disable_user",
    "share_project",
    "share_area",
    "add_member",
    "remove_member",
    "change_member_role",
    "update_share",
    "create_invite",
    "revoke_invite",
    "set_acl",
    "update_acl",
];

/// Absolute safety invariant: rejects permanent hard-delete (`PurgeTrashed`) whenever
/// `actor_type == ActorType::Agent` (or `forbid_hard_delete` is enforced).
pub fn assert_agent_safe_action(
    actor_type: ActorType,
    forbid_hard_delete: bool,
    action: &DomainAction,
) -> Result<(), McpError> {
    if (actor_type == ActorType::Agent || forbid_hard_delete)
        && matches!(action, DomainAction::PurgeTrashed { .. })
    {
        return Err(McpError::forbidden(
            "hard_delete_forbidden",
            "PurgeTrashed / permanent hard delete is strictly forbidden for AI agent actors",
        ));
    }
    Ok(())
}

/// Returns ONLY the MCP tool definitions permitted by `scopes`.
///
/// - `Scope::Read` -> `list_view`, `get_task`, `list_projects_and_areas`, `search_tasks`
/// - `Scope::CaptureInbox` or `Scope::WriteTasks` -> `capture_to_inbox`
/// - `Scope::WriteTasks` -> `update_task`, `schedule_task`, `move_task`, `complete_task`,
///   `trash_task`, `manage_checklist`, `create_project`
#[must_use]
pub fn list_tools_for_scopes(scopes: &ScopeSet) -> Vec<McpToolDefinition> {
    let mut tools = Vec::new();

    if scopes.allows(Scope::Read) {
        tools.push(tool_list_view());
        tools.push(tool_get_task());
        tools.push(tool_list_projects_and_areas());
        tools.push(tool_search_tasks());
    }

    if scopes.allows(Scope::CaptureInbox) || scopes.allows(Scope::WriteTasks) {
        tools.push(tool_capture_to_inbox());
    }

    if scopes.allows(Scope::WriteTasks) {
        tools.push(tool_update_task());
        tools.push(tool_schedule_task());
        tools.push(tool_move_task());
        tools.push(tool_complete_task());
        tools.push(tool_trash_task());
        tools.push(tool_manage_checklist());
        tools.push(tool_create_project());
    }

    tools
}

/// Dispatches an MCP `tools/call` invocation with strict scope enforcement,
/// absolute hard-delete/admin guardrails, and `ActorType::Agent` attribution.
pub async fn call_tool(
    state: &AppState,
    auth: &AuthContext,
    tool_name: &str,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let normalized = tool_name.trim().to_ascii_lowercase();

    // 1. Explicit hard-delete & admin/sharing guardrail denial.
    if FORBIDDEN_HARD_DELETE_TOOLS.contains(&normalized.as_str())
        || normalized.contains("purge")
        || normalized.contains("empty_trash")
        || normalized.contains("hard_delete")
    {
        return Err(McpError::forbidden(
            "hard_delete_forbidden",
            format!(
                "tool '{tool_name}' is permanently disabled for MCP agents (Trash-only guardrail)"
            ),
        ));
    }

    if FORBIDDEN_ADMIN_AND_SHARING_TOOLS.contains(&normalized.as_str())
        || normalized.starts_with("admin_")
        || normalized.starts_with("auth_")
        || normalized.starts_with("share_")
    {
        return Err(McpError::forbidden(
            "admin_operation_forbidden",
            format!("tool '{tool_name}' is an admin/auth/sharing operation forbidden via MCP"),
        ));
    }

    // 2. Scope-gated dispatch.
    match tool_name {
        // Scope::Read tools
        "list_view" => {
            require_scope(auth, Scope::Read, tool_name)?;
            handle_list_view(state, auth, arguments).await
        }
        "get_task" => {
            require_scope(auth, Scope::Read, tool_name)?;
            handle_get_task(state, auth, arguments).await
        }
        "list_projects_and_areas" => {
            require_scope(auth, Scope::Read, tool_name)?;
            handle_list_projects_and_areas(state, auth, arguments).await
        }
        "search_tasks" => {
            require_scope(auth, Scope::Read, tool_name)?;
            handle_search_tasks(state, auth, arguments).await
        }

        // Scope::CaptureInbox or Scope::WriteTasks
        "capture_to_inbox" => {
            if !auth.scopes.allows(Scope::CaptureInbox) && !auth.scopes.allows(Scope::WriteTasks) {
                return Err(McpError::forbidden(
                    "insufficient_scope",
                    "tool 'capture_to_inbox' requires scope 'capture_inbox' or 'write_tasks'",
                ));
            }
            handle_capture_to_inbox(state, auth, arguments).await
        }

        // Scope::WriteTasks tools
        "update_task" => {
            require_scope(auth, Scope::WriteTasks, tool_name)?;
            handle_update_task(state, auth, arguments).await
        }
        "schedule_task" => {
            require_scope(auth, Scope::WriteTasks, tool_name)?;
            handle_schedule_task(state, auth, arguments).await
        }
        "move_task" => {
            require_scope(auth, Scope::WriteTasks, tool_name)?;
            handle_move_task(state, auth, arguments).await
        }
        "complete_task" => {
            require_scope(auth, Scope::WriteTasks, tool_name)?;
            handle_complete_task(state, auth, arguments).await
        }
        "trash_task" => {
            require_scope(auth, Scope::WriteTasks, tool_name)?;
            handle_trash_task(state, auth, arguments).await
        }
        "manage_checklist" => {
            require_scope(auth, Scope::WriteTasks, tool_name)?;
            handle_manage_checklist(state, auth, arguments).await
        }
        "create_project" => {
            require_scope(auth, Scope::WriteTasks, tool_name)?;
            handle_create_project(state, auth, arguments).await
        }

        other => Err(McpError::not_found(
            "unknown_tool",
            format!("unknown MCP tool '{other}'"),
        )),
    }
}

fn require_scope(auth: &AuthContext, scope: Scope, tool_name: &str) -> Result<(), McpError> {
    if auth.scopes.allows(scope) {
        Ok(())
    } else {
        Err(McpError::forbidden(
            "insufficient_scope",
            format!("tool '{tool_name}' requires scope '{}'", scope.as_str()),
        ))
    }
}

// ============================================================================
// SyncService::push Bridge with Agent Attribution & Hard-Delete Guardrail
// ============================================================================

/// Pushes one or more [`DomainAction`]s strictly through [`crate::sync::SyncService::push`]
/// with `ActorType::Agent`, caller's `user_id` & `token_id`, and `forbid_hard_delete: true`.
async fn push_agent_actions(
    state: &AppState,
    auth: &AuthContext,
    allow_capture_inbox_delegation: bool,
    actions: Vec<DomainAction>,
) -> Result<PushResponse, McpError> {
    if actions.is_empty() {
        return Err(McpError::invalid_params(
            "no_mutations",
            "at least one field change is required",
        ));
    }

    // Enforce absolute hard-delete guardrail BEFORE touching SyncService.
    for action in &actions {
        assert_agent_safe_action(ActorType::Agent, true, action)?;
    }

    let now = now_timestamp();
    let actor_id = ActorId::from_uuid(auth.user_id.as_uuid());

    let ops: Vec<OpEnvelope> = actions
        .into_iter()
        .map(|action| OpEnvelope {
            protocol_version: PROTOCOL_VERSION,
            op_id: OpId::new(),
            actor_id,
            actor_type: ActorType::Agent,
            timestamp_ms: now,
            client_seq: MCP_CLIENT_SEQ.fetch_add(1, Ordering::Relaxed),
            action,
        })
        .collect();

    // Build an explicit agent-scoped AuthContext preserving caller's `user_id` & `token_id`
    // and unconditionally locking `actor_type = ActorType::Agent` + `forbid_hard_delete = true`.
    let mut effective_scopes = auth.scopes.clone();
    if allow_capture_inbox_delegation && auth.scopes.allows(Scope::CaptureInbox) {
        // `capture_to_inbox` has already been scope-checked and constrained to Inbox-only
        // CreateTask / UpsertChecklistItem ops; delegate `WriteTasks` strictly for SyncService::push.
        effective_scopes.insert(Scope::WriteTasks);
    }

    let push_auth = AuthContext {
        user_id: auth.user_id,
        session_id: None,
        token_id: auth.token_id,
        actor_type: ActorType::Agent,
        scopes: effective_scopes,
        forbid_hard_delete: true,
        via_cookie: false,
    };

    let device_id = auth
        .token_id
        .map_or_else(|| "mcp:agent".to_string(), |tid| format!("mcp:{tid}"));

    let resp = state
        .sync
        .push(
            &push_auth,
            PushRequest {
                protocol_version: PROTOCOL_VERSION,
                device_id,
                ops,
            },
        )
        .await?;

    if let Some(rejection) = resp.rejected.first() {
        if rejection.code == "permission_denied" || rejection.code == "hard_delete_forbidden" {
            return Err(McpError::forbidden(
                if rejection.code == "hard_delete_forbidden" {
                    "hard_delete_forbidden"
                } else {
                    "permission_denied"
                },
                rejection.reason.clone(),
            ));
        }
        return Err(McpError::invalid_params(
            "operation_rejected",
            format!("{}: {}", rejection.code, rejection.reason),
        ));
    }

    Ok(resp)
}

// ============================================================================
// Read Tool Implementations (Scope::Read)
// ============================================================================

#[derive(Debug, Deserialize)]
struct ListViewArgs {
    view: String,
    #[serde(default)]
    today: Option<String>,
    #[serde(default)]
    tag_ids: Vec<String>,
    #[serde(default)]
    group_today_by_project: bool,
}

async fn handle_list_view(
    state: &AppState,
    auth: &AuthContext,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let args: ListViewArgs = parse_args(arguments)?;
    let kind = match args.view.trim().to_ascii_lowercase().as_str() {
        "inbox" => ViewKind::Inbox,
        "today" => ViewKind::Today,
        "upcoming" => ViewKind::Upcoming,
        "anytime" => ViewKind::Anytime,
        "someday" => ViewKind::Someday,
        "logbook" => ViewKind::Logbook,
        other => {
            return Err(McpError::invalid_params(
                "invalid_view",
                format!(
                    "unsupported view '{other}'; expected one of: inbox, today, upcoming, anytime, someday, logbook"
                ),
            ));
        }
    };

    let today = parse_optional_date(args.today.as_deref())?.unwrap_or_else(today_utc);
    let tag_filter = parse_tag_ids(&args.tag_ids)?;

    let snapshot = state.sync.snapshot(auth).await?;
    let query = ViewQuery::new(kind)
        .with_tags(tag_filter)
        .with_today_grouped(args.group_today_by_project);
    let view_result =
        evaluate_view_from_snapshot(snapshot.to_core_snapshot(), auth.user_id, query, today);

    McpToolCallResult::json(json!({
        "view": args.view,
        "today": today,
        "latest_seq": snapshot.latest_seq,
        "result": view_result,
    }))
}

#[derive(Debug, Deserialize)]
struct GetTaskArgs {
    task_id: String,
}

async fn handle_get_task(
    state: &AppState,
    auth: &AuthContext,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let args: GetTaskArgs = parse_args(arguments)?;
    let task_id = parse_task_id(&args.task_id)?;

    let Some(task) = state.repo.get_task(task_id).await? else {
        return Err(McpError::not_found(
            "task_not_found",
            format!("task '{task_id}' not found"),
        ));
    };

    if !state
        .sync
        .acl()
        .can_read(auth.user_id, EntityRef::Task(task_id))
        .await?
    {
        return Err(McpError::forbidden(
            "permission_denied",
            "not authorized to read this task",
        ));
    }

    // Strict UserTaskPlan isolation: ONLY caller's own plan is ever read.
    let personal_plan = state.repo.get_user_task_plan(auth.user_id, task_id).await?;
    let checklist_items = state.repo.list_checklist_items(task_id).await?;
    let reminders = state.repo.list_reminders_by_task(task_id).await?;
    let external_refs = state.repo.list_external_refs_by_task(task_id).await?;

    McpToolCallResult::json(json!({
        "task": task,
        "personal_plan": personal_plan,
        "checklist_items": checklist_items,
        "reminders": reminders,
        "external_refs": external_refs,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ListProjectsAndAreasArgs {
    #[serde(default)]
    include_completed: bool,
    #[serde(default)]
    include_trashed: bool,
}

async fn handle_list_projects_and_areas(
    state: &AppState,
    auth: &AuthContext,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let args: ListProjectsAndAreasArgs = if arguments.is_null() {
        ListProjectsAndAreasArgs::default()
    } else {
        parse_args(arguments)?
    };

    let snapshot = state.sync.snapshot(auth).await?;
    let projects: Vec<_> = snapshot
        .entities
        .projects
        .into_iter()
        .filter(|p| {
            let trashed_ok = args.include_trashed || p.trashed_at.is_none();
            let lifecycle_ok =
                args.include_completed || matches!(p.lifecycle, LifecycleState::Open);
            trashed_ok && lifecycle_ok
        })
        .collect();

    let project_ids: std::collections::HashSet<ProjectId> = projects.iter().map(|p| p.id).collect();
    let headings: Vec<_> = snapshot
        .entities
        .headings
        .into_iter()
        .filter(|h| project_ids.contains(&h.project_id) && h.archived_at.is_none())
        .collect();

    McpToolCallResult::json(json!({
        "areas": snapshot.entities.areas,
        "projects": projects,
        "headings": headings,
        "latest_seq": snapshot.latest_seq,
    }))
}

#[derive(Debug, Deserialize)]
struct SearchTasksArgs {
    query: String,
    #[serde(default)]
    deep: bool,
    #[serde(default)]
    include_logbook: Option<bool>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn handle_search_tasks(
    state: &AppState,
    auth: &AuthContext,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let args: SearchTasksArgs = parse_args(arguments)?;
    let query_text = args.query.trim();
    if query_text.is_empty() {
        return Err(McpError::invalid_params(
            "empty_query",
            "search query must not be empty",
        ));
    }

    let limit = args
        .limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);

    let snapshot = state.sync.snapshot(auth).await?;
    let core_snapshot = snapshot.to_core_snapshot();
    let task_map: HashMap<TaskId, _> = core_snapshot
        .tasks
        .iter()
        .map(|t| (t.id, t.clone()))
        .collect();
    let workspace = WorkspaceState::from_snapshot(core_snapshot);

    let search_query = SearchQuery {
        text: query_text.to_string(),
        mode: if args.deep {
            SearchMode::DeepSearch
        } else {
            SearchMode::QuickFind
        },
        tab: CommandPaletteTab::Todos,
        include_logbook: args.include_logbook.unwrap_or(args.deep),
        tag_filter: Vec::new(),
        limit: Some(limit),
    };

    let results = search(&workspace, &search_query);
    let matched_tasks: Vec<_> = results
        .matched_task_ids()
        .into_iter()
        .filter_map(|id| task_map.get(&id).cloned())
        .collect();

    McpToolCallResult::json(json!({
        "query": query_text,
        "deep": args.deep,
        "mode": results.mode,
        "can_continue_search": results.can_continue_search,
        "hits": results.hits,
        "tasks": matched_tasks,
    }))
}

// ============================================================================
// Capture Tool Implementation (Scope::CaptureInbox or Scope::WriteTasks)
// ============================================================================

#[derive(Debug, Deserialize)]
struct CaptureToInboxArgs {
    title: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    checklist: Vec<String>,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    parse_tokens: bool,
    #[serde(default)]
    today: Option<String>,
}

async fn handle_capture_to_inbox(
    state: &AppState,
    auth: &AuthContext,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let args: CaptureToInboxArgs = parse_args(arguments)?;
    let raw_title = args.title.trim();
    if raw_title.is_empty() {
        return Err(McpError::invalid_params(
            "empty_title",
            "task title must not be empty",
        ));
    }

    let mut clean_title = raw_title.to_string();
    let mut deadline: Option<CalendarDate> = None;
    let mut effort_minutes: Option<u16> = None;
    let mut tag_ids: Vec<TagId> = Vec::new();
    let mut parsed_when = None;
    let mut extracted_token_count = 0usize;

    if args.parse_tokens {
        let local_today = parse_optional_date(args.today.as_deref())?.unwrap_or_else(today_utc);

        // Only inspect existing projects/tags if caller ALSO holds `Scope::Read`;
        // a `capture_inbox`-only PAT never reads workspace metadata.
        let (known_projects, known_tags) = if auth.scopes.allows(Scope::Read) {
            let snap = state.sync.snapshot(auth).await?;
            let projects: Vec<ProjectRef> = snap
                .entities
                .projects
                .into_iter()
                .filter(|p| p.trashed_at.is_none() && matches!(p.lifecycle, LifecycleState::Open))
                .map(|p| ProjectRef {
                    id: p.id,
                    title: p.title,
                })
                .collect();
            let tags: HashMap<String, TagId> = snap
                .entities
                .tags
                .into_iter()
                .map(|t| (t.name.to_ascii_lowercase(), t.id))
                .collect();
            (projects, tags)
        } else {
            (Vec::new(), HashMap::new())
        };

        let parsed = finalize_capture_tokens(raw_title, local_today, &known_projects);
        if !parsed.clean_title.trim().is_empty() {
            clean_title = parsed.clean_title.trim().to_string();
        }
        deadline = parsed.deadline;
        effort_minutes = parsed.effort_minutes;
        parsed_when = parsed.when;
        extracted_token_count = parsed.extracted_tokens.len();

        for tag_name in parsed.tags {
            if let Some(&tid) = known_tags.get(&tag_name.to_ascii_lowercase())
                && !tag_ids.contains(&tid)
            {
                tag_ids.push(tid);
            }
        }
    }

    let task_id = TaskId::new();
    let mut actions = vec![DomainAction::CreateTask {
        task_id,
        title: clean_title.clone(),
        notes: args.notes.unwrap_or_default(),
        processing: ProcessingState::Inbox,
        parent: None,
        deadline,
        effort_minutes,
        assignee_id: None,
        source_url: args
            .source_url
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty()),
        tag_ids,
    }];

    let mut checklist_item_ids = Vec::new();
    for step in args.checklist {
        let trimmed = step.trim();
        if trimmed.is_empty() {
            continue;
        }
        let item_id = ChecklistItemId::new();
        checklist_item_ids.push(item_id);
        actions.push(DomainAction::UpsertChecklistItem {
            item_id,
            task_id,
            text: trimmed.to_string(),
            completed: false,
        });
    }

    if let Some(when) = parsed_when {
        actions.push(DomainAction::AssignPersonalPlan {
            user_id: auth.user_id,
            task_id,
            planning: when.planning,
            evening_intent: when.evening_intent,
            today_order: FieldPatch::Unchanged,
        });
    }

    let push_resp = push_agent_actions(state, auth, true, actions).await?;

    McpToolCallResult::json(json!({
        "task_id": task_id,
        "title": clean_title,
        "processing": "inbox",
        "checklist_item_ids": checklist_item_ids,
        "extracted_tokens": extracted_token_count,
        "actor_type": ActorType::Agent,
        "accepted_op_ids": push_resp.accepted_op_ids,
        "latest_seq": push_resp.latest_seq,
    }))
}

// ============================================================================
// Write Tool Implementations (Scope::WriteTasks)
// ============================================================================

async fn handle_update_task(
    state: &AppState,
    auth: &AuthContext,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let obj = arguments.as_object().ok_or_else(|| {
        McpError::invalid_params("invalid_arguments", "arguments must be a JSON object")
    })?;

    let task_id = parse_task_id(required_str(obj, "task_id")?)?;

    let title = optional_string(obj, "title")?;
    if let Some(ref t) = title
        && t.trim().is_empty()
    {
        return Err(McpError::invalid_params(
            "empty_title",
            "title cannot be empty",
        ));
    }
    let notes = optional_string(obj, "notes")?;

    let source_url_patch = match obj.get("source_url") {
        None => FieldPatch::Unchanged,
        Some(Value::Null) => FieldPatch::Clear,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                FieldPatch::Clear
            } else {
                FieldPatch::Set(trimmed.to_string())
            }
        }
        Some(_) => {
            return Err(McpError::invalid_params(
                "invalid_source_url",
                "source_url must be a string or null",
            ));
        }
    };

    let assignee_patch = match obj.get("assignee_id") {
        None => FieldPatch::Unchanged,
        Some(Value::Null) => FieldPatch::Clear,
        Some(Value::String(s)) => FieldPatch::Set(parse_user_id(s)?),
        Some(_) => {
            return Err(McpError::invalid_params(
                "invalid_assignee_id",
                "assignee_id must be a UUID string or null",
            ));
        }
    };

    let assignee_to_validate = match &assignee_patch {
        FieldPatch::Set(uid) => Some(*uid),
        FieldPatch::Unchanged | FieldPatch::Clear => None,
    };

    let mut actions = Vec::new();
    if title.is_some()
        || notes.is_some()
        || !matches!(source_url_patch, FieldPatch::Unchanged)
        || !matches!(assignee_patch, FieldPatch::Unchanged)
    {
        actions.push(DomainAction::UpdateTaskContent {
            task_id,
            title,
            notes,
            assignee_id: assignee_patch,
            source_url: source_url_patch,
        });
    }

    if let Some(deadline_val) = obj.get("deadline") {
        let deadline = match deadline_val {
            Value::Null => None,
            Value::String(s) => Some(parse_date(s)?),
            _ => {
                return Err(McpError::invalid_params(
                    "invalid_deadline",
                    "deadline must be 'YYYY-MM-DD' or null",
                ));
            }
        };
        actions.push(DomainAction::AssignDeadline { task_id, deadline });
    }

    if let Some(effort_val) = obj.get("effort_minutes") {
        let effort_minutes = match effort_val {
            Value::Null => None,
            Value::Number(n) => {
                let raw = n.as_u64().ok_or_else(|| {
                    McpError::invalid_params(
                        "invalid_effort_minutes",
                        "effort_minutes must be a non-negative integer or null",
                    )
                })?;
                let mins = u16::try_from(raw).map_err(|_| {
                    McpError::invalid_params(
                        "invalid_effort_minutes",
                        "effort_minutes exceeds maximum allowed value",
                    )
                })?;
                Some(mins)
            }
            _ => {
                return Err(McpError::invalid_params(
                    "invalid_effort_minutes",
                    "effort_minutes must be a non-negative integer or null",
                ));
            }
        };
        actions.push(DomainAction::SetEffort {
            task_id,
            effort_minutes,
        });
    }

    if let Some(tags_val) = obj.get("tag_ids") {
        let raw_tags: Vec<String> = serde_json::from_value(tags_val.clone()).map_err(|_| {
            McpError::invalid_params(
                "invalid_tag_ids",
                "tag_ids must be an array of UUID strings",
            )
        })?;
        let tag_ids = parse_tag_ids(&raw_tags)?;
        actions.push(DomainAction::SetItemTags {
            target: TagTarget::Task(task_id),
            tag_ids,
        });
    }

    if actions.is_empty() {
        return Err(McpError::invalid_params(
            "no_mutations",
            "at least one field change is required",
        ));
    }

    // Pre-validate task write permission and assignee membership BEFORE pushing a multi-op batch
    // so an invalid assignee can never leave deadline/effort/tags partially committed.
    if !state
        .sync
        .acl()
        .can_write_shared(auth.user_id, EntityRef::Task(task_id))
        .await?
    {
        return Err(McpError::forbidden(
            "permission_denied",
            "not authorized to update this task",
        ));
    }
    if let Some(assignee_id) = assignee_to_validate {
        state
            .sync
            .acl()
            .validate_task_assignee(task_id, assignee_id)
            .await?;
    }

    let push_resp = push_agent_actions(state, auth, false, actions).await?;

    McpToolCallResult::json(json!({
        "task_id": task_id,
        "updated": true,
        "actor_type": ActorType::Agent,
        "accepted_op_ids": push_resp.accepted_op_ids,
        "latest_seq": push_resp.latest_seq,
    }))
}

#[derive(Debug, Deserialize)]
struct ScheduleTaskArgs {
    task_id: String,
    planning: String,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    evening_intent: bool,
}

async fn handle_schedule_task(
    state: &AppState,
    auth: &AuthContext,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let args: ScheduleTaskArgs = parse_args(arguments)?;
    let task_id = parse_task_id(&args.task_id)?;

    let planning = match args.planning.trim().to_ascii_lowercase().as_str() {
        "active" | "anytime" => PlanningBucket::Active,
        "someday" => PlanningBucket::Someday,
        "today" => {
            let date = parse_optional_date(args.date.as_deref())?.unwrap_or_else(today_utc);
            PlanningBucket::Scheduled(date)
        }
        "scheduled" => {
            let date_str = args.date.as_deref().ok_or_else(|| {
                McpError::invalid_params(
                    "missing_date",
                    "'date' (YYYY-MM-DD) is required when planning is 'scheduled'",
                )
            })?;
            PlanningBucket::Scheduled(parse_date(date_str)?)
        }
        other => {
            return Err(McpError::invalid_params(
                "invalid_planning",
                format!(
                    "unsupported planning bucket '{other}'; expected active, someday, today, or scheduled"
                ),
            ));
        }
    };

    let evening_intent = if matches!(planning, PlanningBucket::Scheduled(_)) {
        args.evening_intent
    } else {
        false
    };

    // Strict Personal Today Overlay invariant: ALWAYS scoped to `auth.user_id`.
    let push_resp = push_agent_actions(
        state,
        auth,
        false,
        vec![DomainAction::AssignPersonalPlan {
            user_id: auth.user_id,
            task_id,
            planning,
            evening_intent,
            today_order: FieldPatch::Unchanged,
        }],
    )
    .await?;

    McpToolCallResult::json(json!({
        "task_id": task_id,
        "user_id": auth.user_id,
        "planning": planning,
        "evening_intent": evening_intent,
        "actor_type": ActorType::Agent,
        "accepted_op_ids": push_resp.accepted_op_ids,
        "latest_seq": push_resp.latest_seq,
    }))
}

#[derive(Debug, Deserialize)]
struct MoveTaskArgs {
    task_id: String,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    heading_id: Option<String>,
    #[serde(default)]
    area_id: Option<String>,
    #[serde(default)]
    processing: Option<String>,
}

async fn handle_move_task(
    state: &AppState,
    auth: &AuthContext,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let args: MoveTaskArgs = parse_args(arguments)?;
    let task_id = parse_task_id(&args.task_id)?;

    if args.project_id.is_some() && args.area_id.is_some() {
        return Err(McpError::invalid_params(
            "conflicting_parent",
            "cannot specify both project_id and area_id",
        ));
    }
    if args.heading_id.is_some() && args.project_id.is_none() {
        return Err(McpError::invalid_params(
            "heading_without_project",
            "heading_id requires project_id",
        ));
    }

    let parent = if let Some(ref pid_str) = args.project_id {
        let project_id = parse_project_id(pid_str)?;
        let heading_id = match args.heading_id.as_deref() {
            Some(hid_str) => Some(parse_heading_id(hid_str)?),
            None => None,
        };
        Some(TaskParent::Project {
            project_id,
            heading_id,
        })
    } else if let Some(ref aid_str) = args.area_id {
        Some(TaskParent::Area(parse_area_id(aid_str)?))
    } else {
        None
    };

    let processing = match args.processing.as_deref().map(str::trim) {
        Some(s) if s.eq_ignore_ascii_case("inbox") => {
            if parent.is_some() {
                return Err(McpError::invalid_params(
                    "invalid_inbox_parent",
                    "inbox tasks cannot have a project_id or area_id parent",
                ));
            }
            ProcessingState::Inbox
        }
        Some(s) if s.eq_ignore_ascii_case("processed") => ProcessingState::Processed,
        None => ProcessingState::Processed,
        Some(other) => {
            return Err(McpError::invalid_params(
                "invalid_processing",
                format!("unsupported processing state '{other}'; expected 'inbox' or 'processed'"),
            ));
        }
    };

    let push_resp = push_agent_actions(
        state,
        auth,
        false,
        vec![DomainAction::MoveTask {
            task_id,
            parent,
            processing,
        }],
    )
    .await?;

    McpToolCallResult::json(json!({
        "task_id": task_id,
        "parent": parent,
        "processing": processing,
        "actor_type": ActorType::Agent,
        "accepted_op_ids": push_resp.accepted_op_ids,
        "latest_seq": push_resp.latest_seq,
    }))
}

#[derive(Debug, Deserialize)]
struct CompleteTaskArgs {
    task_id: String,
    #[serde(default)]
    action: Option<String>,
}

async fn handle_complete_task(
    state: &AppState,
    auth: &AuthContext,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let args: CompleteTaskArgs = parse_args(arguments)?;
    let task_id = parse_task_id(&args.task_id)?;

    let mode = args
        .action
        .as_deref()
        .map(str::trim)
        .unwrap_or("complete")
        .to_ascii_lowercase();

    let domain_action = match mode.as_str() {
        "complete" => DomainAction::CompleteTask {
            task_id,
            completed_by: auth.user_id,
        },
        "cancel" => DomainAction::CancelTask { task_id },
        "reopen" => DomainAction::ReopenTask { task_id },
        other => {
            return Err(McpError::invalid_params(
                "invalid_lifecycle_action",
                format!("unsupported action '{other}'; expected complete, cancel, or reopen"),
            ));
        }
    };

    let push_resp = push_agent_actions(state, auth, false, vec![domain_action]).await?;

    McpToolCallResult::json(json!({
        "task_id": task_id,
        "action": mode,
        "actor_type": ActorType::Agent,
        "accepted_op_ids": push_resp.accepted_op_ids,
        "latest_seq": push_resp.latest_seq,
    }))
}

#[derive(Debug, Deserialize)]
struct TrashTaskArgs {
    task_id: String,
    #[serde(default)]
    restore: bool,
}

async fn handle_trash_task(
    state: &AppState,
    auth: &AuthContext,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let args: TrashTaskArgs = parse_args(arguments)?;
    let task_id = parse_task_id(&args.task_id)?;

    // Strictly soft Trash / Restore ONLY — permanent purge is NEVER exposed.
    let domain_action = if args.restore {
        DomainAction::RestoreTask { task_id }
    } else {
        DomainAction::TrashTask { task_id }
    };

    let push_resp = push_agent_actions(state, auth, false, vec![domain_action]).await?;

    McpToolCallResult::json(json!({
        "task_id": task_id,
        "trashed": !args.restore,
        "recoverable": true,
        "actor_type": ActorType::Agent,
        "accepted_op_ids": push_resp.accepted_op_ids,
        "latest_seq": push_resp.latest_seq,
    }))
}

#[derive(Debug, Deserialize)]
struct ManageChecklistArgs {
    task_id: String,
    operation: String,
    #[serde(default)]
    item_id: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    completed: Option<bool>,
}

async fn handle_manage_checklist(
    state: &AppState,
    auth: &AuthContext,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let args: ManageChecklistArgs = parse_args(arguments)?;
    let task_id = parse_task_id(&args.task_id)?;
    let op = args.operation.trim().to_ascii_lowercase();

    // Verify task write authorization BEFORE inspecting checklist items so unauthorized
    // callers receive a uniform `403 permission_denied` without leaking item existence.
    if !state
        .sync
        .acl()
        .can_write_shared(auth.user_id, EntityRef::Task(task_id))
        .await?
    {
        return Err(McpError::forbidden(
            "permission_denied",
            "not authorized to mutate checklist items on this task",
        ));
    }

    let (item_id, domain_action) = match op.as_str() {
        "add" => {
            let text = args
                .text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    McpError::invalid_params("missing_text", "'text' is required for add")
                })?;
            let item_id = match args.item_id.as_deref() {
                Some(raw) => parse_checklist_item_id(raw)?,
                None => ChecklistItemId::new(),
            };
            (
                item_id,
                DomainAction::UpsertChecklistItem {
                    item_id,
                    task_id,
                    text: text.to_string(),
                    completed: args.completed.unwrap_or(false),
                },
            )
        }
        "update" => {
            let item_id = parse_checklist_item_id(args.item_id.as_deref().ok_or_else(|| {
                McpError::invalid_params("missing_item_id", "'item_id' is required for update")
            })?)?;
            let existing = find_task_checklist_item(state, task_id, item_id).await?;
            let text = args
                .text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&existing.text)
                .to_string();
            let completed = args.completed.unwrap_or(existing.completed);
            (
                item_id,
                DomainAction::UpsertChecklistItem {
                    item_id,
                    task_id,
                    text,
                    completed,
                },
            )
        }
        "toggle" => {
            let item_id = parse_checklist_item_id(args.item_id.as_deref().ok_or_else(|| {
                McpError::invalid_params("missing_item_id", "'item_id' is required for toggle")
            })?)?;
            let existing = find_task_checklist_item(state, task_id, item_id).await?;
            let completed = args.completed.unwrap_or(!existing.completed);
            (
                item_id,
                DomainAction::ToggleChecklistItem { item_id, completed },
            )
        }
        "delete" => {
            let item_id = parse_checklist_item_id(args.item_id.as_deref().ok_or_else(|| {
                McpError::invalid_params("missing_item_id", "'item_id' is required for delete")
            })?)?;
            let _ = find_task_checklist_item(state, task_id, item_id).await?;
            (item_id, DomainAction::DeleteChecklistItem { item_id })
        }
        other => {
            return Err(McpError::invalid_params(
                "invalid_checklist_operation",
                format!("unsupported operation '{other}'; expected add, update, toggle, or delete"),
            ));
        }
    };

    let push_resp = push_agent_actions(state, auth, false, vec![domain_action]).await?;

    McpToolCallResult::json(json!({
        "task_id": task_id,
        "item_id": item_id,
        "operation": op,
        "actor_type": ActorType::Agent,
        "accepted_op_ids": push_resp.accepted_op_ids,
        "latest_seq": push_resp.latest_seq,
    }))
}

async fn find_task_checklist_item(
    state: &AppState,
    task_id: TaskId,
    item_id: ChecklistItemId,
) -> Result<opending_core::ChecklistItem, McpError> {
    let items = state.repo.list_checklist_items(task_id).await?;
    items
        .into_iter()
        .find(|item| item.id == item_id)
        .ok_or_else(|| {
            McpError::not_found(
                "checklist_item_not_found",
                format!("checklist item '{item_id}' not found on task '{task_id}'"),
            )
        })
}

#[derive(Debug, Deserialize)]
struct CreateProjectArgs {
    title: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    area_id: Option<String>,
    #[serde(default)]
    planning: Option<String>,
    #[serde(default)]
    scheduled_date: Option<String>,
    #[serde(default)]
    deadline: Option<String>,
    #[serde(default)]
    tag_ids: Vec<String>,
}

async fn handle_create_project(
    state: &AppState,
    auth: &AuthContext,
    arguments: Value,
) -> Result<McpToolCallResult, McpError> {
    let args: CreateProjectArgs = parse_args(arguments)?;
    let title = args.title.trim();
    if title.is_empty() {
        return Err(McpError::invalid_params(
            "empty_title",
            "project title must not be empty",
        ));
    }

    let area_id = match args.area_id.as_deref() {
        Some(raw) => Some(parse_area_id(raw)?),
        None => None,
    };

    let planning = match args
        .planning
        .as_deref()
        .map(str::trim)
        .unwrap_or("active")
        .to_ascii_lowercase()
        .as_str()
    {
        "active" => PlanningBucket::Active,
        "someday" => PlanningBucket::Someday,
        "scheduled" => {
            let date_str = args.scheduled_date.as_deref().ok_or_else(|| {
                McpError::invalid_params(
                    "missing_scheduled_date",
                    "'scheduled_date' (YYYY-MM-DD) is required when planning is 'scheduled'",
                )
            })?;
            PlanningBucket::Scheduled(parse_date(date_str)?)
        }
        other => {
            return Err(McpError::invalid_params(
                "invalid_planning",
                format!(
                    "unsupported project planning '{other}'; expected active, someday, or scheduled"
                ),
            ));
        }
    };

    let deadline = parse_optional_date(args.deadline.as_deref())?;
    let tag_ids = parse_tag_ids(&args.tag_ids)?;
    let project_id = ProjectId::new();

    let push_resp = push_agent_actions(
        state,
        auth,
        false,
        vec![DomainAction::CreateProject {
            project_id,
            title: title.to_string(),
            notes: args.notes.unwrap_or_default(),
            area_id,
            planning,
            deadline,
            tag_ids,
        }],
    )
    .await?;

    McpToolCallResult::json(json!({
        "project_id": project_id,
        "title": title,
        "area_id": area_id,
        "planning": planning,
        "actor_type": ActorType::Agent,
        "accepted_op_ids": push_resp.accepted_op_ids,
        "latest_seq": push_resp.latest_seq,
    }))
}

// ============================================================================
// Parsing Helpers
// ============================================================================

fn parse_args<T: serde::de::DeserializeOwned>(arguments: Value) -> Result<T, McpError> {
    serde_json::from_value(arguments).map_err(|err| {
        McpError::invalid_params(
            "invalid_arguments",
            format!("invalid tool arguments: {err}"),
        )
    })
}

fn required_str<'a>(
    obj: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<&'a str, McpError> {
    obj.get(key).and_then(Value::as_str).ok_or_else(|| {
        McpError::invalid_params("missing_param", format!("missing required '{key}'"))
    })
}

fn optional_string(
    obj: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<String>, McpError> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(McpError::invalid_params(
            "invalid_param",
            format!("'{key}' must be a string"),
        )),
    }
}

fn parse_task_id(raw: &str) -> Result<TaskId, McpError> {
    TaskId::from_str(raw.trim()).map_err(|_| {
        McpError::invalid_params("invalid_task_id", format!("invalid task_id UUID '{raw}'"))
    })
}

fn parse_project_id(raw: &str) -> Result<ProjectId, McpError> {
    ProjectId::from_str(raw.trim()).map_err(|_| {
        McpError::invalid_params(
            "invalid_project_id",
            format!("invalid project_id UUID '{raw}'"),
        )
    })
}

fn parse_area_id(raw: &str) -> Result<AreaId, McpError> {
    AreaId::from_str(raw.trim()).map_err(|_| {
        McpError::invalid_params("invalid_area_id", format!("invalid area_id UUID '{raw}'"))
    })
}

fn parse_heading_id(raw: &str) -> Result<HeadingId, McpError> {
    HeadingId::from_str(raw.trim()).map_err(|_| {
        McpError::invalid_params(
            "invalid_heading_id",
            format!("invalid heading_id UUID '{raw}'"),
        )
    })
}

fn parse_checklist_item_id(raw: &str) -> Result<ChecklistItemId, McpError> {
    ChecklistItemId::from_str(raw.trim()).map_err(|_| {
        McpError::invalid_params(
            "invalid_checklist_item_id",
            format!("invalid checklist item_id UUID '{raw}'"),
        )
    })
}

fn parse_user_id(raw: &str) -> Result<UserId, McpError> {
    UserId::from_str(raw.trim()).map_err(|_| {
        McpError::invalid_params("invalid_user_id", format!("invalid user_id UUID '{raw}'"))
    })
}

fn parse_tag_ids(raw: &[String]) -> Result<Vec<TagId>, McpError> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let tid = TagId::from_str(item.trim()).map_err(|_| {
            McpError::invalid_params("invalid_tag_id", format!("invalid tag_id UUID '{item}'"))
        })?;
        out.push(tid);
    }
    Ok(out)
}

fn parse_date(raw: &str) -> Result<CalendarDate, McpError> {
    CalendarDate::from_str(raw.trim()).map_err(|_| {
        McpError::invalid_params(
            "invalid_date",
            format!("invalid calendar date '{raw}'; expected YYYY-MM-DD"),
        )
    })
}

fn today_utc() -> CalendarDate {
    timestamp_to_calendar_date(now_timestamp(), 0)
        .unwrap_or_else(|| CalendarDate::new(1970, 1, 1).expect("epoch date"))
}

fn parse_optional_date(raw: Option<&str>) -> Result<Option<CalendarDate>, McpError> {
    match raw {
        Some(s) if !s.trim().is_empty() => Ok(Some(parse_date(s)?)),
        _ => Ok(None),
    }
}

// ============================================================================
// Tool Definitions (JSON Schemas)
// ============================================================================

fn tool_list_view() -> McpToolDefinition {
    McpToolDefinition {
        name: "list_view",
        description: "List tasks for a smart view (inbox, today, upcoming, anytime, someday, or logbook) evaluated for the authenticated user.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "view": {
                    "type": "string",
                    "enum": ["inbox", "today", "upcoming", "anytime", "someday", "logbook"]
                },
                "today": { "type": "string", "description": "Optional YYYY-MM-DD local date override." },
                "tag_ids": { "type": "array", "items": { "type": "string" } },
                "group_today_by_project": { "type": "boolean" }
            },
            "required": ["view"],
            "additionalProperties": false
        }),
    }
}

fn tool_get_task() -> McpToolDefinition {
    McpToolDefinition {
        name: "get_task",
        description: "Fetch a single authorized task along with the caller's personal plan, checklist items, reminders, and external refs.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "task_id": { "type": "string", "description": "UUID of the task." }
            },
            "required": ["task_id"],
            "additionalProperties": false
        }),
    }
}

fn tool_list_projects_and_areas() -> McpToolDefinition {
    McpToolDefinition {
        name: "list_projects_and_areas",
        description: "List authorized Areas, Projects, and active Headings visible to the authenticated user.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "include_completed": { "type": "boolean" },
                "include_trashed": { "type": "boolean" }
            },
            "additionalProperties": false
        }),
    }
}

fn tool_search_tasks() -> McpToolDefinition {
    McpToolDefinition {
        name: "search_tasks",
        description: "Search authorized tasks using Quick Find (titles) or deep search (notes, checklists, and Logbook history).",
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": { "type": "string" },
                "deep": { "type": "boolean", "description": "When true, searches notes, checklist items, and Logbook." },
                "include_logbook": { "type": "boolean" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
            },
            "required": ["query"],
            "additionalProperties": false
        }),
    }
}

fn tool_capture_to_inbox() -> McpToolDefinition {
    McpToolDefinition {
        name: "capture_to_inbox",
        description: "Quick-capture a new task into the user's Inbox with optional notes, checklist items, source URL, and natural-language token parsing.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "checklist": { "type": "array", "items": { "type": "string" } },
                "source_url": { "type": "string" },
                "parse_tokens": { "type": "boolean" },
                "today": { "type": "string", "description": "Optional YYYY-MM-DD date anchor when parse_tokens is true." }
            },
            "required": ["title"],
            "additionalProperties": false
        }),
    }
}

fn tool_update_task() -> McpToolDefinition {
    McpToolDefinition {
        name: "update_task",
        description: "Update a task's title, Markdown notes, source URL, assignee, deadline, effort estimate, or direct tags.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "task_id": { "type": "string" },
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "source_url": { "type": ["string", "null"] },
                "assignee_id": { "type": ["string", "null"] },
                "deadline": { "type": ["string", "null"], "description": "YYYY-MM-DD or null to clear." },
                "effort_minutes": { "type": ["integer", "null"], "minimum": 0 },
                "tag_ids": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["task_id"],
            "additionalProperties": false
        }),
    }
}

fn tool_schedule_task() -> McpToolDefinition {
    McpToolDefinition {
        name: "schedule_task",
        description: "Update the caller's personal UserTaskPlan schedule (active, someday, today, or scheduled on a YYYY-MM-DD date with optional This Evening intent).",
        input_schema: json!({
            "type": "object",
            "properties": {
                "task_id": { "type": "string" },
                "planning": { "type": "string", "enum": ["active", "someday", "today", "scheduled"] },
                "date": { "type": "string", "description": "YYYY-MM-DD calendar date (required when planning is 'scheduled')." },
                "evening_intent": { "type": "boolean" }
            },
            "required": ["task_id", "planning"],
            "additionalProperties": false
        }),
    }
}

fn tool_move_task() -> McpToolDefinition {
    McpToolDefinition {
        name: "move_task",
        description: "Move a task into a Project (optionally under a Heading), an Area, Inbox, or top-level processed list.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "task_id": { "type": "string" },
                "project_id": { "type": ["string", "null"] },
                "heading_id": { "type": ["string", "null"] },
                "area_id": { "type": ["string", "null"] },
                "processing": { "type": "string", "enum": ["inbox", "processed"] }
            },
            "required": ["task_id"],
            "additionalProperties": false
        }),
    }
}

fn tool_complete_task() -> McpToolDefinition {
    McpToolDefinition {
        name: "complete_task",
        description: "Mark a task as completed, canceled, or reopened.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "task_id": { "type": "string" },
                "action": { "type": "string", "enum": ["complete", "cancel", "reopen"] }
            },
            "required": ["task_id"],
            "additionalProperties": false
        }),
    }
}

fn tool_trash_task() -> McpToolDefinition {
    McpToolDefinition {
        name: "trash_task",
        description: "Soft-delete a task into recoverable Trash (or restore it). Permanent purge is never permitted for AI agents.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "task_id": { "type": "string" },
                "restore": { "type": "boolean" }
            },
            "required": ["task_id"],
            "additionalProperties": false
        }),
    }
}

fn tool_manage_checklist() -> McpToolDefinition {
    McpToolDefinition {
        name: "manage_checklist",
        description: "Add, update, toggle, or delete a checklist item on a task.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "task_id": { "type": "string" },
                "operation": { "type": "string", "enum": ["add", "update", "toggle", "delete"] },
                "item_id": { "type": "string" },
                "text": { "type": "string" },
                "completed": { "type": "boolean" }
            },
            "required": ["task_id", "operation"],
            "additionalProperties": false
        }),
    }
}

fn tool_create_project() -> McpToolDefinition {
    McpToolDefinition {
        name: "create_project",
        description: "Create a new Project optionally inside an Area with initial planning bucket, deadline, notes, and tags.",
        input_schema: json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "area_id": { "type": "string" },
                "planning": { "type": "string", "enum": ["active", "someday", "scheduled"] },
                "scheduled_date": { "type": "string" },
                "deadline": { "type": "string" },
                "tag_ids": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["title"],
            "additionalProperties": false
        }),
    }
}
