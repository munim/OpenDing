//! Structured HTTP error types and `SyncService::push` rejection mapping for `/api/v1/*`.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::Value;
use thiserror::Error;

use crate::auth::{ApiErrorBody, Error as AuthError};
use crate::db::DbError;
use crate::sharing::ShareError;
use crate::sync::{PushResponse, SyncError};

/// Errors returned by `/api/v1/*` REST API handlers and middleware.
#[derive(Debug, Error)]
pub enum ApiError {
    /// Authentication or token scope failure.
    #[error(transparent)]
    Auth(#[from] AuthError),

    /// Sync service failure.
    #[error(transparent)]
    Sync(#[from] SyncError),

    /// Sharing or ACL resolution error.
    #[error(transparent)]
    Share(#[from] ShareError),

    /// Storage repository error.
    #[error("database error: {0}")]
    Db(#[from] DbError),

    /// Client supplied invalid input (`400 Bad Request`).
    #[error("bad request ({code}): {message}")]
    BadRequest {
        /// Machine-readable error code.
        code: String,
        /// Human-readable error message.
        message: String,
        /// Optional diagnostic details.
        details: Option<Value>,
    },

    /// Authenticated caller lacks permission (`403 Forbidden`).
    #[error("forbidden ({code}): {message}")]
    Forbidden {
        /// Machine-readable error code.
        code: String,
        /// Human-readable error message.
        message: String,
    },

    /// Target resource was not found or is inaccessible (`404 Not Found`).
    #[error("not found ({code}): {message}")]
    NotFound {
        /// Machine-readable error code.
        code: String,
        /// Human-readable error message.
        message: String,
    },

    /// State conflict (`409 Conflict`).
    #[error("conflict ({code}): {message}")]
    Conflict {
        /// Machine-readable error code.
        code: String,
        /// Human-readable error message.
        message: String,
    },

    /// Unexpected internal error (`500 Internal Server Error`).
    #[error("internal api error: {0}")]
    Internal(String),
}

impl ApiError {
    /// Creates a `400 Bad Request` error.
    pub fn bad_request(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::BadRequest {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    /// Creates a `403 Forbidden` error.
    pub fn forbidden(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Forbidden {
            code: code.into(),
            message: message.into(),
        }
    }

    /// Creates a `404 Not Found` error.
    pub fn not_found(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::NotFound {
            code: code.into(),
            message: message.into(),
        }
    }

    /// Creates a `409 Conflict` error.
    pub fn conflict(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Conflict {
            code: code.into(),
            message: message.into(),
        }
    }

    /// Inspects a [`PushResponse`] and converts the first rejected op into a matching HTTP error.
    pub fn ensure_push_accepted(resp: &PushResponse) -> Result<(), Self> {
        let Some(first) = resp.rejected.first() else {
            return Ok(());
        };
        let code = first.code.as_str();
        let reason = first.reason.clone();
        match code {
            "permission_denied" | "hard_delete_forbidden" | "actor_mismatch" => {
                Err(Self::forbidden(code, reason))
            }
            "not_found" => Err(Self::not_found(code, reason)),
            "conflict" => Err(Self::conflict(code, reason)),
            _ if reason.to_ascii_lowercase().contains("not found") => {
                Err(Self::not_found("not_found", reason))
            }
            _ => Err(Self::bad_request(code, reason)),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::Auth(err) => err.into_response(),
            Self::Sync(err) => err.into_response(),
            Self::Share(err) => err.into_response(),
            Self::BadRequest {
                code,
                message,
                details,
            } => (
                StatusCode::BAD_REQUEST,
                Json(ApiErrorBody {
                    code,
                    message,
                    details,
                }),
            )
                .into_response(),
            Self::Forbidden { code, message } => (
                StatusCode::FORBIDDEN,
                Json(ApiErrorBody {
                    code,
                    message,
                    details: None,
                }),
            )
                .into_response(),
            Self::NotFound { code, message } => (
                StatusCode::NOT_FOUND,
                Json(ApiErrorBody {
                    code,
                    message,
                    details: None,
                }),
            )
                .into_response(),
            Self::Conflict { code, message } => (
                StatusCode::CONFLICT,
                Json(ApiErrorBody {
                    code,
                    message,
                    details: None,
                }),
            )
                .into_response(),
            Self::Db(_) | Self::Internal(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiErrorBody {
                    code: "internal_error".to_string(),
                    message: "internal server error".to_string(),
                    details: None,
                }),
            )
                .into_response(),
        }
    }
}
