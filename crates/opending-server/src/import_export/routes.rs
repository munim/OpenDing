//! Axum 0.8 HTTP handlers for `/api/v1/import/preview`, `/api/v1/import/commit`,
//! `/api/v1/export/json`, and `/api/v1/export/markdown`.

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
    ActionContext, ActionMetadata, ActorCapabilities, ActorId, ActorType, OpId, Timestamp,
    WorkspaceState, apply_action_with_context, workspace_state_from_snapshot,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::auth::crypto::now_timestamp;
use crate::auth::{ApiErrorBody, AuthContext, AuthState, Error as AuthError, Scope};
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
    /// Import validation or parsing failure (`400 Bad Request`).
    #[error(transparent)]
    Import(#[from] ImportError),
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
            Self::Internal(_) => (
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
    let now = now_timestamp();
    let today = utc_date_from_timestamp(now);
    let ctx = ImportContext::new(auth.user_id, now, today, req.mode);

    // Hydrate existing snapshot for Replace mode when caller can read workspace state.
    let existing_snapshot = if req.mode == ImportMode::Replace
        && (auth.scopes.allows(Scope::Read) || auth.scopes.allows(Scope::Sync))
    {
        Some(sync.snapshot(&auth).await?.to_core_snapshot())
    } else {
        None
    };

    let plan =
        plan_import_with_existing(req.format, &req.content, &ctx, existing_snapshot.as_ref())?;

    // Atomic dry-run pre-flight: validate every generated DomainAction against an in-memory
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
