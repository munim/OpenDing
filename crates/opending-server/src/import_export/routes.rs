//! Axum 0.8 HTTP handlers for `/api/v1/import/preview`, `/api/v1/import/commit`,
//! `/api/v1/export/json`, and `/api/v1/export/markdown`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, FromRef, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use opending_core::import_export::{
    ImportContext, ImportError, ImportFormat, ImportMode, ImportPreview, PortableBackupV1,
    export_markdown_tree, plan_import, plan_import_with_existing, utc_date_from_timestamp,
};
use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION};
use opending_core::{
    ActionContext, ActionMetadata, ActorCapabilities, ActorId, ActorType, AreaId, DomainAction,
    FieldPatch, OpId, OrderContext, ProjectId, PurgeTarget, ShareRole, ShareScope, Snapshot, TagId,
    TagTarget, TaskParent, Timestamp, UserId, WorkspaceState, apply_action_with_context,
    workspace_state_from_snapshot,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::auth::crypto::now_timestamp;
use crate::auth::{ApiErrorBody, AuthContext, AuthState, Error as AuthError, Scope};
use crate::db::{DbError, Repository};
use crate::sharing::{AclService, EntityRef, ShareError};
use crate::sync::{MAX_PUSH_BATCH_SIZE, PushRequest, SyncError, SyncService};

/// Maximum accepted request body size for `/api/v1/import/*` endpoints (16 MiB).
pub const MAX_IMPORT_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Request body for `POST /api/v1/import/preview` and `POST /api/v1/import/commit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportRequest {
    /// Payload format (`opending_json`, `things3_json`, `todoist_json`, `todoist_csv`, `markdown`).
    pub format: ImportFormat,
    /// Conflict strategy (`merge` remaps UUIDs deterministically; `replace` keeps source UUIDs).
    #[serde(default)]
    pub mode: ImportMode,
    /// Raw UTF-8 file contents to parse and validate.
    pub content: String,
}

/// Dry-run response returned by `POST /api/v1/import/preview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPreviewResponse {
    /// Parsed import format.
    pub format: ImportFormat,
    /// Selected import mode.
    pub mode: ImportMode,
    /// Flattened preview counts and warnings.
    #[serde(flatten)]
    pub preview: ImportPreview,
}

/// Commit summary returned by `POST /api/v1/import/commit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportCommitResponse {
    /// Parsed import format.
    pub format: ImportFormat,
    /// Selected import mode.
    pub mode: ImportMode,
    /// Flattened preview counts and warnings.
    #[serde(flatten)]
    pub preview: ImportPreview,
    /// Number of domain operations accepted by the sync engine.
    pub applied_ops: usize,
    /// Latest server sync cursor after the commit completed.
    pub latest_seq: u64,
}

/// Structured HTTP error returned by `/api/v1/import/*` and `/api/v1/export/*` routes.
#[derive(Debug, Error)]
pub enum ImportExportError {
    /// Authentication or scope authorization error.
    #[error(transparent)]
    Auth(#[from] AuthError),
    /// Sync service persistence or authorization error.
    #[error(transparent)]
    Sync(#[from] SyncError),
    /// Database error during pre-flight inspection.
    #[error("database error: {0}")]
    Db(#[from] DbError),
    /// Sharing / ACL error during pre-flight authorization.
    #[error(transparent)]
    Share(#[from] ShareError),
    /// Import validation or parsing failure (`400 Bad Request`).
    #[error(transparent)]
    Import(#[from] ImportError),
    /// Atomic pre-flight RBAC rejection (`403 Forbidden`).
    #[error("import forbidden ({code}): {message}")]
    Forbidden {
        /// Stable machine-readable error code.
        code: &'static str,
        /// Human-readable error message.
        message: String,
    },
    /// Atomic pre-flight or commit rejection (`400 Bad Request`).
    #[error("import rejected ({code}): {message}")]
    Rejected {
        /// Stable machine-readable error code.
        code: &'static str,
        /// Human-readable error message.
        message: String,
    },
    /// Payload exceeded server size limit (`413 Payload Too Large`).
    #[error("import payload exceeds maximum size of {MAX_IMPORT_BODY_BYTES} bytes")]
    PayloadTooLarge,
    /// Unexpected serialization or internal error.
    #[error("internal export error: {0}")]
    Internal(String),
}

impl IntoResponse for ImportExportError {
    fn into_response(self) -> Response {
        match self {
            Self::Auth(err) => err.into_response(),
            Self::Sync(err) => err.into_response(),
            Self::Share(err) => err.into_response(),
            Self::Import(err) => {
                let code = match err {
                    ImportError::EmptyInput => "empty_import_payload",
                    ImportError::InvalidJson(_) => "invalid_json",
                    ImportError::InvalidFormat { .. } => "invalid_format",
                    ImportError::UnsupportedSchemaVersion(_) => "unsupported_schema_version",
                    ImportError::Validation(_) => "import_validation_failed",
                    ImportError::InvalidCsv(_) => "invalid_csv",
                    ImportError::InvalidMarkdown(_) => "invalid_markdown",
                };
                (
                    StatusCode::BAD_REQUEST,
                    Json(ApiErrorBody {
                        code: code.to_string(),
                        message: err.to_string(),
                        details: None,
                    }),
                )
                    .into_response()
            }
            Self::Forbidden { code, message } => (
                StatusCode::FORBIDDEN,
                Json(ApiErrorBody {
                    code: code.to_string(),
                    message,
                    details: None,
                }),
            )
                .into_response(),
            Self::Rejected { code, message } => (
                StatusCode::BAD_REQUEST,
                Json(ApiErrorBody {
                    code: code.to_string(),
                    message,
                    details: None,
                }),
            )
                .into_response(),
            Self::PayloadTooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(ApiErrorBody {
                    code: "payload_too_large".to_string(),
                    message: format!(
                        "import content exceeds maximum size of {MAX_IMPORT_BODY_BYTES} bytes"
                    ),
                    details: None,
                }),
            )
                .into_response(),
            Self::Db(_) | Self::Internal(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiErrorBody {
                    code: "internal_error".to_string(),
                    message: "internal import/export error".to_string(),
                    details: None,
                }),
            )
                .into_response(),
        }
    }
}

/// Builds the `/api/v1/import/*` and `/api/v1/export/*` sub-router.
pub fn import_export_router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    AuthState: FromRef<S>,
    Arc<SyncService>: FromRef<S>,
{
    let import_routes = Router::new()
        .route("/api/v1/import/preview", post(import_preview_handler))
        .route("/api/v1/import/commit", post(import_commit_handler::<S>))
        .layer(DefaultBodyLimit::max(MAX_IMPORT_BODY_BYTES));

    let export_routes = Router::new()
        .route("/api/v1/export/json", get(export_json_handler::<S>))
        .route("/api/v1/export/markdown", get(export_markdown_handler::<S>));

    import_routes.merge(export_routes)
}

async fn import_preview_handler(
    auth: AuthContext,
    Json(req): Json<ImportRequest>,
) -> Result<Json<ImportPreviewResponse>, ImportExportError> {
    auth.require_scope(Scope::WriteTasks)?;
    if req.content.len() > MAX_IMPORT_BODY_BYTES {
        return Err(ImportExportError::PayloadTooLarge);
    }

    let now = now_timestamp();
    let today = utc_date_from_timestamp(now);
    let ctx = ImportContext::new(auth.user_id, now, today, req.mode);

    let plan = plan_import(req.format, &req.content, &ctx)?;
    Ok(Json(ImportPreviewResponse {
        format: req.format,
        mode: req.mode,
        preview: plan.preview,
    }))
}

async fn import_commit_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Json(req): Json<ImportRequest>,
) -> Result<Json<ImportCommitResponse>, ImportExportError>
where
    S: Clone + Send + Sync + 'static,
    Arc<SyncService>: FromRef<S>,
{
    auth.require_scope(Scope::WriteTasks)?;
    if req.content.len() > MAX_IMPORT_BODY_BYTES {
        return Err(ImportExportError::PayloadTooLarge);
    }

    let sync = Arc::<SyncService>::from_ref(&state);
    let acl = sync.acl();
    let repo = acl.repo();
    let now = now_timestamp();
    let today = utc_date_from_timestamp(now);
    let ctx = ImportContext::new(auth.user_id, now, today, req.mode);

    // Always hydrate `auth.user_id`'s personal workspace snapshot internally via Repository
    // for Replace mode (never exposed in the HTTP response and strictly excluding shared
    // containers/tasks owned by other users).
    let existing_snapshot = if req.mode == ImportMode::Replace {
        Some(load_personal_workspace_snapshot(repo.as_ref(), auth.user_id).await?)
    } else {
        None
    };

    let plan =
        plan_import_with_existing(req.format, &req.content, &ctx, existing_snapshot.as_ref())?;

    // Atomic dry-run pre-flight #1: validate EVERY generated DomainAction against an in-memory
    // WorkspaceState BEFORE touching persistent storage or broadcasting WS events.
    let mut preflight_state = existing_snapshot
        .map(workspace_state_from_snapshot)
        .unwrap_or_else(WorkspaceState::default);
    let actor_id = ActorId::from_uuid(auth.user_id.as_uuid());
    let action_ctx = ActionContext {
        capabilities: ActorCapabilities {
            allow_permanent_purge: !auth.forbid_hard_delete && auth.actor_type != ActorType::Agent,
        },
        today: None,
    };

    for (idx, action) in plan.actions.iter().enumerate() {
        let meta = ActionMetadata {
            op_id: OpId::new(),
            actor_id,
            actor_type: auth.actor_type,
            timestamp_ms: Timestamp::from_millis(now.as_millis().saturating_add(idx as i64)),
        };
        apply_action_with_context(&mut preflight_state, action.clone(), meta, action_ctx).map_err(
            |err| ImportExportError::Rejected {
                code: "import_preflight_failed",
                message: format!("import action #{idx} failed atomic validation: {err}"),
            },
        )?;
    }

    // Atomic dry-run pre-flight #2: validate EVERY generated DomainAction against live DB
    // existence & RBAC/ACL permissions BEFORE pushing chunk #1 through SyncService::push.
    preflight_authorize_actions(repo.as_ref(), acl, &auth, &plan.actions).await?;

    // Push generated actions in batches through SyncService::push so every entity is
    // persisted to Repository + sync_ops and broadcast live over WebSocket/SSE.
    let mut applied_ops = 0usize;
    let mut latest_seq = 0u64;
    let mut client_seq: u64 = 1;

    for chunk in plan.actions.chunks(MAX_PUSH_BATCH_SIZE) {
        let mut ops = Vec::with_capacity(chunk.len());
        for action in chunk {
            let ts = Timestamp::from_millis(now.as_millis().saturating_add(client_seq as i64));
            ops.push(OpEnvelope {
                protocol_version: PROTOCOL_VERSION,
                op_id: OpId::new(),
                actor_id,
                actor_type: auth.actor_type,
                timestamp_ms: ts,
                client_seq,
                action: action.clone(),
            });
            client_seq += 1;
        }

        let push_resp = sync
            .push(
                &auth,
                PushRequest {
                    protocol_version: PROTOCOL_VERSION,
                    device_id: "server-import".to_string(),
                    ops,
                },
            )
            .await?;

        if let Some(rej) = push_resp.rejected.first() {
            return Err(ImportExportError::Rejected {
                code: "import_sync_rejected",
                message: format!(
                    "sync engine rejected imported op ({}): {}",
                    rej.code, rej.reason
                ),
            });
        }

        applied_ops += push_resp.accepted_op_ids.len();
        latest_seq = push_resp.latest_seq;
    }

    Ok(Json(ImportCommitResponse {
        format: req.format,
        mode: req.mode,
        preview: plan.preview,
        applied_ops,
        latest_seq,
    }))
}

async fn export_json_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
) -> Result<Response, ImportExportError>
where
    S: Clone + Send + Sync + 'static,
    Arc<SyncService>: FromRef<S>,
{
    auth.require_scope(Scope::Read)?;
    let sync = Arc::<SyncService>::from_ref(&state);
    let snapshot = sync.snapshot(&auth).await?;
    let core_snapshot = snapshot.to_core_snapshot();
    let backup = PortableBackupV1::from_snapshot(&core_snapshot, snapshot.server_time_ms);
    let body = backup
        .to_json_pretty()
        .map_err(|err| ImportExportError::Internal(err.to_string()))?;

    let date_str = utc_date_from_timestamp(snapshot.server_time_ms).to_string();
    let disposition = format!("attachment; filename=\"opending-backup-{date_str}.json\"");

    let mut resp = (StatusCode::OK, body).into_response();
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    if let Ok(val) = HeaderValue::from_str(&disposition) {
        resp.headers_mut().insert(CONTENT_DISPOSITION, val);
    }
    Ok(resp)
}

async fn export_markdown_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
) -> Result<Response, ImportExportError>
where
    S: Clone + Send + Sync + 'static,
    Arc<SyncService>: FromRef<S>,
{
    auth.require_scope(Scope::Read)?;
    let sync = Arc::<SyncService>::from_ref(&state);
    let snapshot = sync.snapshot(&auth).await?;
    let core_snapshot = snapshot.to_core_snapshot();
    let markdown = export_markdown_tree(&core_snapshot, Some(auth.user_id));

    let date_str = utc_date_from_timestamp(snapshot.server_time_ms).to_string();
    let disposition = format!("attachment; filename=\"opending-export-{date_str}.md\"");

    let mut resp = (StatusCode::OK, markdown).into_response();
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/markdown; charset=utf-8"),
    );
    if let Ok(val) = HeaderValue::from_str(&disposition) {
        resp.headers_mut().insert(CONTENT_DISPOSITION, val);
    }
    Ok(resp)
}

/// Loads ONLY `user_id`'s personally owned workspace snapshot directly from [`Repository`],
/// strictly excluding shared Areas, Projects, and Tasks owned by other users.
async fn load_personal_workspace_snapshot(
    repo: &dyn Repository,
    user_id: UserId,
) -> Result<Snapshot, ImportExportError> {
    let mut areas = Vec::new();
    let mut owned_area_ids = HashSet::new();
    for area in repo.list_areas_by_owner(user_id).await? {
        if area.created_by == user_id
            && !has_foreign_owner_grant_db(repo, ShareScope::Area(area.id), user_id).await?
        {
            owned_area_ids.insert(area.id);
            areas.push(area);
        }
    }

    let mut projects = Vec::new();
    let mut owned_project_ids = HashSet::new();
    let mut headings = Vec::new();
    for project in repo.list_projects_by_owner(user_id, true).await? {
        let area_ok = project
            .area_id
            .is_none_or(|aid| owned_area_ids.contains(&aid));
        if project.created_by == user_id
            && area_ok
            && !has_foreign_owner_grant_db(repo, ShareScope::Project(project.id), user_id).await?
        {
            owned_project_ids.insert(project.id);
            headings.extend(repo.list_headings_by_project(project.id).await?);
            projects.push(project);
        }
    }

    let mut tasks = Vec::new();
    let mut owned_task_ids = HashSet::new();
    for task in repo.list_tasks_by_owner(user_id, true).await? {
        if task.created_by != user_id {
            continue;
        }
        let parent_owned = match task.parent {
            None => true,
            Some(TaskParent::Area(aid)) => owned_area_ids.contains(&aid),
            Some(TaskParent::Project { project_id, .. }) => owned_project_ids.contains(&project_id),
        };
        if parent_owned {
            owned_task_ids.insert(task.id);
            tasks.push(task);
        }
    }

    let mut checklist_items = Vec::new();
    let mut reminders = Vec::new();
    let mut external_refs = Vec::new();
    for &task_id in &owned_task_ids {
        checklist_items.extend(repo.list_checklist_items(task_id).await?);
        reminders.extend(repo.list_reminders_by_task(task_id).await?);
        external_refs.extend(repo.list_external_refs_by_task(task_id).await?);
    }

    let tags = repo.list_tags_by_owner(user_id).await?;
    let repeat_templates = repo.list_repeat_templates_by_owner(user_id).await?;
    let user_task_plans = repo
        .list_user_task_plans(user_id, None)
        .await?
        .into_iter()
        .filter(|plan| plan.user_id == user_id && owned_task_ids.contains(&plan.task_id))
        .collect();

    Ok(Snapshot {
        tasks,
        user_task_plans,
        projects,
        areas,
        headings,
        checklist_items,
        tags,
        reminders,
        repeat_templates,
        order_entries: Vec::new(),
        external_refs,
        share_grants: Vec::new(),
    })
}

async fn has_foreign_owner_grant_db(
    repo: &dyn Repository,
    scope: ShareScope,
    user_id: UserId,
) -> Result<bool, ImportExportError> {
    let shares = repo.list_resource_shares(scope).await?;
    let mut has_explicit_owner = false;
    let mut user_is_owner = false;
    for grant in shares {
        if grant.role == ShareRole::Owner {
            has_explicit_owner = true;
            if grant.user_id == user_id {
                user_is_owner = true;
            }
        }
    }
    Ok(has_explicit_owner && !user_is_owner)
}

/// Authoritatively pre-validates EVERY action in `actions` against live DB records and
/// `AclService` RBAC BEFORE committing any chunk to [`SyncService::push`].
async fn preflight_authorize_actions(
    repo: &dyn Repository,
    acl: &AclService<dyn Repository>,
    auth: &AuthContext,
    actions: &[DomainAction],
) -> Result<(), ImportExportError> {
    let user_id = auth.user_id;
    let owned_tag_ids: HashSet<TagId> = repo
        .list_tags_by_owner(user_id)
        .await?
        .into_iter()
        .map(|t| t.id)
        .collect();
    let mut created_areas: HashSet<AreaId> = HashSet::new();
    let mut created_projects: HashSet<ProjectId> = HashSet::new();
    let mut checked_area_write: HashMap<AreaId, bool> = HashMap::new();
    let mut checked_project_write: HashMap<ProjectId, bool> = HashMap::new();

    for (idx, action) in actions.iter().enumerate() {
        match action {
            DomainAction::PurgeTrashed { .. } if auth.forbid_hard_delete => {
                return Err(ImportExportError::Forbidden {
                    code: "hard_delete_forbidden",
                    message:
                        "agent/mcp tokens are forbidden from performing permanent hard deletes"
                            .to_string(),
                });
            }
            // DeleteTag is REST-only; reject the whole import before sending any chunk to sync.
            DomainAction::DeleteTag { .. } => {
                return Err(ImportExportError::Rejected {
                    code: "unsupported_action",
                    message: "delete_tag is not supported by server imports".to_string(),
                });
            }
            DomainAction::UpsertTag { tag_id, .. } => {
                if repo.get_tag(*tag_id).await?.is_some() && !owned_tag_ids.contains(tag_id) {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_tag",
                        message: format!(
                            "import action #{idx} cannot overwrite tag {tag_id} owned by another user"
                        ),
                    });
                }
            }
            DomainAction::CreateArea { area_id, .. } => {
                if repo.get_area(*area_id).await?.is_some() {
                    if !acl
                        .can_write_shared(user_id, EntityRef::Area(*area_id))
                        .await?
                    {
                        return Err(ImportExportError::Forbidden {
                            code: "forbidden_area",
                            message: format!(
                                "import action #{idx} cannot access area {area_id} owned by another user"
                            ),
                        });
                    }
                    return Err(ImportExportError::Rejected {
                        code: "entity_already_exists",
                        message: format!("import action #{idx}: area {area_id} already exists"),
                    });
                }
                created_areas.insert(*area_id);
            }
            DomainAction::UpdateArea { area_id, .. }
            | DomainAction::SetItemTags {
                target: TagTarget::Area(area_id),
                ..
            } => {
                if !created_areas.contains(area_id)
                    && repo.get_area(*area_id).await?.is_some()
                    && !can_write_area_cached(acl, user_id, *area_id, &mut checked_area_write)
                        .await?
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_area",
                        message: format!(
                            "import action #{idx} lacks write permission on area {area_id}"
                        ),
                    });
                }
            }
            DomainAction::CreateProject {
                project_id,
                area_id,
                ..
            } => {
                if repo.get_project(*project_id).await?.is_some() {
                    if !acl
                        .can_write_shared(user_id, EntityRef::Project(*project_id))
                        .await?
                    {
                        return Err(ImportExportError::Forbidden {
                            code: "forbidden_project",
                            message: format!(
                                "import action #{idx} cannot access project {project_id} owned by another user"
                            ),
                        });
                    }
                    return Err(ImportExportError::Rejected {
                        code: "entity_already_exists",
                        message: format!(
                            "import action #{idx}: project {project_id} already exists"
                        ),
                    });
                }
                if let Some(aid) = area_id
                    && !created_areas.contains(aid)
                    && repo.get_area(*aid).await?.is_some()
                    && !can_write_area_cached(acl, user_id, *aid, &mut checked_area_write).await?
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_area",
                        message: format!(
                            "import action #{idx} lacks write permission on parent area {aid}"
                        ),
                    });
                }
                created_projects.insert(*project_id);
            }
            DomainAction::UpdateProject {
                project_id,
                area_id,
                ..
            } => {
                if !created_projects.contains(project_id)
                    && repo.get_project(*project_id).await?.is_some()
                    && !can_write_project_cached(
                        acl,
                        user_id,
                        *project_id,
                        &mut checked_project_write,
                    )
                    .await?
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_project",
                        message: format!(
                            "import action #{idx} lacks write permission on project {project_id}"
                        ),
                    });
                }
                if let FieldPatch::Set(aid) = area_id
                    && !created_areas.contains(aid)
                    && repo.get_area(*aid).await?.is_some()
                    && !can_write_area_cached(acl, user_id, *aid, &mut checked_area_write).await?
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_area",
                        message: format!(
                            "import action #{idx} lacks write permission on area {aid}"
                        ),
                    });
                }
            }
            DomainAction::CompleteProject { project_id }
            | DomainAction::SetItemTags {
                target: TagTarget::Project(project_id),
                ..
            } => {
                if !created_projects.contains(project_id)
                    && repo.get_project(*project_id).await?.is_some()
                    && !can_write_project_cached(
                        acl,
                        user_id,
                        *project_id,
                        &mut checked_project_write,
                    )
                    .await?
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_project",
                        message: format!(
                            "import action #{idx} lacks write permission on project {project_id}"
                        ),
                    });
                }
            }
            DomainAction::CreateHeading {
                heading_id,
                project_id,
                ..
            } => {
                if repo.get_heading(*heading_id).await?.is_some() {
                    if !acl
                        .can_write_shared(user_id, EntityRef::Heading(*heading_id))
                        .await?
                    {
                        return Err(ImportExportError::Forbidden {
                            code: "forbidden_heading",
                            message: format!(
                                "import action #{idx} cannot access heading {heading_id}"
                            ),
                        });
                    }
                    return Err(ImportExportError::Rejected {
                        code: "entity_already_exists",
                        message: format!(
                            "import action #{idx}: heading {heading_id} already exists"
                        ),
                    });
                }
                if !created_projects.contains(project_id)
                    && repo.get_project(*project_id).await?.is_some()
                    && !can_write_project_cached(
                        acl,
                        user_id,
                        *project_id,
                        &mut checked_project_write,
                    )
                    .await?
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_project",
                        message: format!(
                            "import action #{idx} lacks write permission on project {project_id}"
                        ),
                    });
                }
            }
            DomainAction::RenameHeading { heading_id, .. }
            | DomainAction::ArchiveHeading { heading_id }
            | DomainAction::UnarchiveHeading { heading_id }
            | DomainAction::TrashHeading { heading_id, .. }
            | DomainAction::RestoreHeading { heading_id } => {
                if repo.get_heading(*heading_id).await?.is_some()
                    && !acl
                        .can_write_shared(user_id, EntityRef::Heading(*heading_id))
                        .await?
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_heading",
                        message: format!(
                            "import action #{idx} lacks write permission on heading {heading_id}"
                        ),
                    });
                }
            }
            DomainAction::CreateTask {
                task_id, parent, ..
            } => {
                if repo.get_task(*task_id).await?.is_some() {
                    if !acl
                        .can_write_shared(user_id, EntityRef::Task(*task_id))
                        .await?
                    {
                        return Err(ImportExportError::Forbidden {
                            code: "forbidden_task",
                            message: format!(
                                "import action #{idx} cannot access task {task_id} owned by another user"
                            ),
                        });
                    }
                    return Err(ImportExportError::Rejected {
                        code: "entity_already_exists",
                        message: format!("import action #{idx}: task {task_id} already exists"),
                    });
                }
                check_parent_write(
                    repo,
                    acl,
                    user_id,
                    *parent,
                    idx,
                    &created_areas,
                    &created_projects,
                    &mut checked_area_write,
                    &mut checked_project_write,
                )
                .await?;
            }
            DomainAction::MoveTask {
                task_id, parent, ..
            } => {
                if repo.get_task(*task_id).await?.is_some()
                    && !acl
                        .can_write_shared(user_id, EntityRef::Task(*task_id))
                        .await?
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_task",
                        message: format!(
                            "import action #{idx} lacks write permission on task {task_id}"
                        ),
                    });
                }
                check_parent_write(
                    repo,
                    acl,
                    user_id,
                    *parent,
                    idx,
                    &created_areas,
                    &created_projects,
                    &mut checked_area_write,
                    &mut checked_project_write,
                )
                .await?;
            }
            DomainAction::UpdateTaskContent { task_id, .. }
            | DomainAction::AssignDeadline { task_id, .. }
            | DomainAction::SetEffort { task_id, .. }
            | DomainAction::CompleteTask { task_id, .. }
            | DomainAction::CancelTask { task_id }
            | DomainAction::ReopenTask { task_id }
            | DomainAction::TrashTask { task_id }
            | DomainAction::RestoreTask { task_id }
            | DomainAction::SetItemTags {
                target: TagTarget::Task(task_id),
                ..
            }
            | DomainAction::UpsertChecklistItem { task_id, .. }
            | DomainAction::UpsertReminder { task_id, .. }
            | DomainAction::UpsertExternalRef { task_id, .. } => {
                if repo.get_task(*task_id).await?.is_some()
                    && !acl
                        .can_write_shared(user_id, EntityRef::Task(*task_id))
                        .await?
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_task",
                        message: format!(
                            "import action #{idx} lacks write permission on task {task_id}"
                        ),
                    });
                }
            }
            DomainAction::AssignPersonalPlan {
                user_id: plan_uid,
                task_id,
                ..
            } => {
                if *plan_uid != user_id {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_personal_plan",
                        message: format!(
                            "import action #{idx} cannot mutate another user's personal plan"
                        ),
                    });
                }
                if repo.get_task(*task_id).await?.is_some()
                    && !acl.can_read(user_id, EntityRef::Task(*task_id)).await?
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_task",
                        message: format!(
                            "import action #{idx} lacks read permission on task {task_id}"
                        ),
                    });
                }
            }
            DomainAction::LogCompleted {
                task_ids,
                project_ids,
            } => {
                for &tid in task_ids {
                    if repo.get_task(tid).await?.is_some()
                        && !acl.can_write_shared(user_id, EntityRef::Task(tid)).await?
                    {
                        return Err(ImportExportError::Forbidden {
                            code: "forbidden_task",
                            message: format!(
                                "import action #{idx} lacks write permission on task {tid}"
                            ),
                        });
                    }
                }
                for &pid in project_ids {
                    if !created_projects.contains(&pid)
                        && repo.get_project(pid).await?.is_some()
                        && !can_write_project_cached(acl, user_id, pid, &mut checked_project_write)
                            .await?
                    {
                        return Err(ImportExportError::Forbidden {
                            code: "forbidden_project",
                            message: format!(
                                "import action #{idx} lacks write permission on project {pid}"
                            ),
                        });
                    }
                }
            }
            DomainAction::UpsertRepeatTemplate {
                template_id,
                parent,
                ..
            } => {
                if let Some(existing_tpl) = repo.get_repeat_template(*template_id).await?
                    && existing_tpl.created_by != user_id
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_repeat_template",
                        message: format!(
                            "import action #{idx} cannot overwrite repeat template {template_id}"
                        ),
                    });
                }
                check_parent_write(
                    repo,
                    acl,
                    user_id,
                    *parent,
                    idx,
                    &created_areas,
                    &created_projects,
                    &mut checked_area_write,
                    &mut checked_project_write,
                )
                .await?;
            }
            DomainAction::PauseRepeatTemplate { template_id, .. }
            | DomainAction::StopRepeatTemplate { template_id } => {
                if let Some(existing_tpl) = repo.get_repeat_template(*template_id).await?
                    && existing_tpl.created_by != user_id
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_repeat_template",
                        message: format!(
                            "import action #{idx} cannot modify repeat template {template_id}"
                        ),
                    });
                }
            }
            DomainAction::ReorderItem { context, .. } => match context {
                OrderContext::PersonalToday(uid) if *uid != user_id => {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_order_context",
                        message: format!(
                            "import action #{idx} cannot modify another user's PersonalToday order"
                        ),
                    });
                }
                OrderContext::Area(aid)
                    if !created_areas.contains(aid)
                        && repo.get_area(*aid).await?.is_some()
                        && !can_write_area_cached(acl, user_id, *aid, &mut checked_area_write)
                            .await? =>
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_area",
                        message: format!(
                            "import action #{idx} lacks write permission on area {aid}"
                        ),
                    });
                }
                OrderContext::Project(pid)
                    if !created_projects.contains(pid)
                        && repo.get_project(*pid).await?.is_some()
                        && !can_write_project_cached(
                            acl,
                            user_id,
                            *pid,
                            &mut checked_project_write,
                        )
                        .await? =>
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_project",
                        message: format!(
                            "import action #{idx} lacks write permission on project {pid}"
                        ),
                    });
                }
                OrderContext::Heading(hid)
                    if repo.get_heading(*hid).await?.is_some()
                        && !acl
                            .can_write_shared(user_id, EntityRef::Heading(*hid))
                            .await? =>
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_heading",
                        message: format!(
                            "import action #{idx} lacks write permission on heading {hid}"
                        ),
                    });
                }
                OrderContext::Checklist(tid)
                    if repo.get_task(*tid).await?.is_some()
                        && !acl.can_write_shared(user_id, EntityRef::Task(*tid)).await? =>
                {
                    return Err(ImportExportError::Forbidden {
                        code: "forbidden_task",
                        message: format!(
                            "import action #{idx} lacks write permission on task {tid}"
                        ),
                    });
                }
                _ => {}
            },
            DomainAction::PurgeTrashed { target } => match target {
                PurgeTarget::Task(tid) => {
                    if repo.get_task(*tid).await?.is_some()
                        && !acl.can_write_shared(user_id, EntityRef::Task(*tid)).await?
                    {
                        return Err(ImportExportError::Forbidden {
                            code: "forbidden_task",
                            message: format!(
                                "import action #{idx} lacks write permission on task {tid}"
                            ),
                        });
                    }
                }
                PurgeTarget::Project(pid) => {
                    if !created_projects.contains(pid)
                        && repo.get_project(*pid).await?.is_some()
                        && !acl
                            .can_trash_resource(user_id, ShareScope::Project(*pid))
                            .await?
                    {
                        return Err(ImportExportError::Forbidden {
                            code: "forbidden_project",
                            message: format!(
                                "import action #{idx} lacks owner permission to purge project {pid}"
                            ),
                        });
                    }
                }
                PurgeTarget::Heading(hid) => {
                    if repo.get_heading(*hid).await?.is_some()
                        && !acl
                            .can_write_shared(user_id, EntityRef::Heading(*hid))
                            .await?
                    {
                        return Err(ImportExportError::Forbidden {
                            code: "forbidden_heading",
                            message: format!(
                                "import action #{idx} lacks write permission on heading {hid}"
                            ),
                        });
                    }
                }
            },
            _ => {}
        }
    }

    Ok(())
}

async fn can_write_area_cached(
    acl: &AclService<dyn Repository>,
    user_id: UserId,
    area_id: AreaId,
    cache: &mut HashMap<AreaId, bool>,
) -> Result<bool, ImportExportError> {
    if let Some(&allowed) = cache.get(&area_id) {
        return Ok(allowed);
    }
    let allowed = acl
        .can_write_shared(user_id, EntityRef::Area(area_id))
        .await?;
    cache.insert(area_id, allowed);
    Ok(allowed)
}

async fn can_write_project_cached(
    acl: &AclService<dyn Repository>,
    user_id: UserId,
    project_id: ProjectId,
    cache: &mut HashMap<ProjectId, bool>,
) -> Result<bool, ImportExportError> {
    if let Some(&allowed) = cache.get(&project_id) {
        return Ok(allowed);
    }
    let allowed = acl
        .can_write_shared(user_id, EntityRef::Project(project_id))
        .await?;
    cache.insert(project_id, allowed);
    Ok(allowed)
}

#[allow(clippy::too_many_arguments)]
async fn check_parent_write(
    repo: &dyn Repository,
    acl: &AclService<dyn Repository>,
    user_id: UserId,
    parent: Option<TaskParent>,
    idx: usize,
    created_areas: &HashSet<AreaId>,
    created_projects: &HashSet<ProjectId>,
    checked_area_write: &mut HashMap<AreaId, bool>,
    checked_project_write: &mut HashMap<ProjectId, bool>,
) -> Result<(), ImportExportError> {
    match parent {
        Some(TaskParent::Area(aid))
            if !created_areas.contains(&aid)
                && repo.get_area(aid).await?.is_some()
                && !can_write_area_cached(acl, user_id, aid, checked_area_write).await? =>
        {
            Err(ImportExportError::Forbidden {
                code: "forbidden_area",
                message: format!("import action #{idx} lacks write permission on area {aid}"),
            })
        }
        Some(TaskParent::Project { project_id, .. })
            if !created_projects.contains(&project_id)
                && repo.get_project(project_id).await?.is_some()
                && !can_write_project_cached(acl, user_id, project_id, checked_project_write)
                    .await? =>
        {
            Err(ImportExportError::Forbidden {
                code: "forbidden_project",
                message: format!(
                    "import action #{idx} lacks write permission on project {project_id}"
                ),
            })
        }
        _ => Ok(()),
    }
}
