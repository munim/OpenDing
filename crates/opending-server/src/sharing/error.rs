//! Error types and HTTP status mapping for the sharing and ACL subsystem.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use opending_core::UserId;
use serde::Serialize;
use thiserror::Error;

use crate::db::DbError;

/// Unified error type returned by [`crate::sharing::AclService`],
/// [`crate::sharing::SharingService`], and sharing HTTP handlers.
#[derive(Debug, Error)]
pub enum ShareError {
    /// Request lacked an authenticated [`crate::sharing::SharingActor`] extension.
    #[error("authentication required")]
    Unauthenticated,

    /// Actor lacks sufficient permission for the requested action.
    #[error("forbidden: {0}")]
    Forbidden(String),

    /// Target resource, member, user, or invite was not found.
    #[error("not found: {0}")]
    NotFound(String),

    /// Caller supplied invalid input parameters.
    #[error("invalid input: {0}")]
    BadRequest(String),

    /// Proposed task assignee is not a current member of the owning resource.
    #[error("invalid assignee: user {user_id} is not a member of the task's owning resource")]
    InvalidAssignee {
        /// Rejected assignee identifier.
        user_id: UserId,
    },

    /// Operation would leave a shared resource with zero remaining owners.
    #[error("cannot demote or remove the last remaining owner of a shared resource")]
    LastOwnerViolation,

    /// Invite cannot be accepted because it is expired, revoked, or exhausted.
    #[error("invite invalid: {0}")]
    InviteInvalid(String),

    /// State conflict (e.g. duplicate resource or concurrent update violation).
    #[error("conflict: {0}")]
    Conflict(String),

    /// Underlying storage failure.
    #[error("database error: {0}")]
    Database(String),
}

/// Convenience result alias for sharing and ACL operations.
pub type ShareResult<T> = Result<T, ShareError>;

impl From<DbError> for ShareError {
    fn from(err: DbError) -> Self {
        match err {
            DbError::NotFound(msg) => Self::NotFound(msg),
            DbError::Conflict(msg) => Self::Conflict(msg),
            DbError::InvalidInput(msg) => Self::BadRequest(msg),
            other => Self::Database(other.to_string()),
        }
    }
}

#[derive(Debug, Serialize)]
struct ErrorEnvelope<'a> {
    error: ErrorBody<'a>,
}

#[derive(Debug, Serialize)]
struct ErrorBody<'a> {
    code: &'a str,
    message: String,
}

impl ShareError {
    /// Returns the HTTP status code corresponding to this error.
    #[must_use]
    pub const fn status_code(&self) -> StatusCode {
        match self {
            Self::Unauthenticated => StatusCode::UNAUTHORIZED,
            Self::Forbidden(_) => StatusCode::FORBIDDEN,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::BadRequest(_) | Self::InvalidAssignee { .. } => StatusCode::BAD_REQUEST,
            Self::LastOwnerViolation | Self::InviteInvalid(_) | Self::Conflict(_) => {
                StatusCode::CONFLICT
            }
            Self::Database(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Returns a stable machine-readable error code.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden(_) => "forbidden",
            Self::NotFound(_) => "not_found",
            Self::BadRequest(_) => "bad_request",
            Self::InvalidAssignee { .. } => "invalid_assignee",
            Self::LastOwnerViolation => "last_owner_violation",
            Self::InviteInvalid(_) => "invite_invalid",
            Self::Conflict(_) => "conflict",
            Self::Database(_) => "internal_error",
        }
    }
}

impl IntoResponse for ShareError {
    fn into_response(self) -> Response {
        let status = self.status_code();
        let code = self.error_code();
        let message = match &self {
            Self::Database(_) => "internal storage error".to_string(),
            other => other.to_string(),
        };
        (
            status,
            Json(ErrorEnvelope {
                error: ErrorBody { code, message },
            }),
        )
            .into_response()
    }
}
