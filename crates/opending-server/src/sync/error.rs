//! Structured HTTP error types for `/api/v1/sync/*` endpoints.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use thiserror::Error;

use crate::auth::ApiErrorBody;
use crate::auth::Error as AuthError;
use crate::db::DbError;
use crate::sharing::ShareError;

/// Errors returned by authoritative sync operations and HTTP handlers.
#[derive(Debug, Error)]
pub enum SyncError {
    /// Authentication or scope authorization failure.
    #[error(transparent)]
    Auth(#[from] AuthError),

    /// Underlying database storage error.
    #[error("database error: {0}")]
    Db(#[from] DbError),

    /// Sharing or ACL policy resolution error.
    #[error("sharing error: {0}")]
    Share(#[from] ShareError),

    /// Client supplied invalid parameters or malformed protocol payload.
    #[error("bad request ({code}): {message}")]
    BadRequest {
        /// Stable machine-readable error code.
        code: &'static str,
        /// Human-readable error message.
        message: String,
    },

    /// Push batch exceeded server maximum operation count.
    #[error("payload too large ({code}): {message}")]
    PayloadTooLarge {
        /// Stable machine-readable error code.
        code: &'static str,
        /// Human-readable error message.
        message: String,
    },

    /// Requested pull cursor has been compacted away; client must re-bootstrap via `/snapshot`.
    #[error("sync cursor compacted ({code}): {message}")]
    Gone {
        /// Stable machine-readable error code (`"resync_required"`).
        code: &'static str,
        /// Human-readable error message.
        message: String,
        /// Current authoritative compaction watermark sequence.
        compaction_watermark: u64,
        /// Latest server sequence number.
        latest_seq: u64,
    },

    /// Unexpected internal server failure.
    #[error("internal sync error: {0}")]
    Internal(String),
}

impl SyncError {
    /// Constructs a `400 Bad Request` sync error.
    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::BadRequest {
            code,
            message: message.into(),
        }
    }

    /// Constructs a `413 Payload Too Large` sync error.
    pub fn payload_too_large(code: &'static str, message: impl Into<String>) -> Self {
        Self::PayloadTooLarge {
            code,
            message: message.into(),
        }
    }

    /// Constructs a `410 Gone` (`resync_required`) error when `since < compaction_watermark`.
    pub fn gone(message: impl Into<String>, compaction_watermark: u64, latest_seq: u64) -> Self {
        Self::Gone {
            code: "resync_required",
            message: message.into(),
            compaction_watermark,
            latest_seq,
        }
    }
}

impl IntoResponse for SyncError {
    fn into_response(self) -> Response {
        match self {
            Self::Auth(err) => err.into_response(),
            Self::Share(err) => err.into_response(),
            Self::BadRequest { code, message } => {
                let body = ApiErrorBody {
                    code: code.to_string(),
                    message,
                    details: None,
                };
                (StatusCode::BAD_REQUEST, Json(body)).into_response()
            }
            Self::PayloadTooLarge { code, message } => {
                let body = ApiErrorBody {
                    code: code.to_string(),
                    message,
                    details: None,
                };
                (StatusCode::PAYLOAD_TOO_LARGE, Json(body)).into_response()
            }
            Self::Gone {
                code,
                message,
                compaction_watermark,
                latest_seq,
            } => {
                let body = ApiErrorBody {
                    code: code.to_string(),
                    message,
                    details: Some(json!({
                        "compaction_watermark": compaction_watermark,
                        "latest_seq": latest_seq,
                    })),
                };
                (StatusCode::GONE, Json(body)).into_response()
            }
            Self::Db(_) | Self::Internal(_) => {
                let body = ApiErrorBody {
                    code: "internal_error".to_string(),
                    message: "internal sync error".to_string(),
                    details: None,
                };
                (StatusCode::INTERNAL_SERVER_ERROR, Json(body)).into_response()
            }
        }
    }
}
