//! Error types and Axum HTTP error responses for the Email-to-Inbox ingestion subsystem.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use thiserror::Error;

use crate::auth::Error as AuthError;
use crate::db::DbError;
use crate::sync::SyncError;

/// Structured JSON error response returned by email ingestion and management endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EmailErrorBody {
    /// Machine-readable error code.
    pub code: String,
    /// Human-readable error description.
    pub message: String,
}

/// Errors produced by email parsing, encryption, deduplication, IMAP workers, or HTTP routes.
#[derive(Debug, Error)]
pub enum EmailIngestError {
    /// Invalid or missing secret slug, HMAC signature, or user authentication (`401`).
    #[error("unauthorized: {message}")]
    Unauthorized {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable error message.
        message: String,
    },
    /// Sender disallowed by allowlist or insufficient scope (`403`).
    #[error("forbidden: {message}")]
    Forbidden {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable error message.
        message: String,
    },
    /// Requested email inbox record does not exist (`404`).
    #[error("not found: {message}")]
    NotFound {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable error message.
        message: String,
    },
    /// Malformed email payload, unsupported content type, or invalid settings (`400`).
    #[error("bad request: {message}")]
    BadRequest {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable error message.
        message: String,
    },
    /// Raw email (> 1 MB) or body (> 64 KB) exceeded configured size guards (`413`).
    #[error("payload too large: {message}")]
    PayloadTooLarge {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable error message.
        message: String,
    },
    /// AES-256-GCM encryption/decryption or key derivation failure (`500`).
    #[error("crypto error: {0}")]
    Crypto(String),
    /// Local SQLite or repository persistence failure (`500`).
    #[error("storage error: {0}")]
    Storage(String),
    /// Sync engine rejection or failure (`500` / `400`).
    #[error("sync error: {0}")]
    Sync(String),
    /// IMAP protocol or TLS transport error (`502`).
    #[error("imap error: {0}")]
    Imap(String),
    /// Delegated authentication/authorization error from `crate::auth`.
    #[error(transparent)]
    Auth(#[from] AuthError),
}

impl EmailIngestError {
    /// Constructs a `401 Unauthorized` error.
    #[must_use]
    pub fn unauthorized(code: &'static str, message: impl Into<String>) -> Self {
        Self::Unauthorized {
            code,
            message: message.into(),
        }
    }

    /// Constructs a `403 Forbidden` error.
    #[must_use]
    pub fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self::Forbidden {
            code,
            message: message.into(),
        }
    }

    /// Constructs a `404 Not Found` error.
    #[must_use]
    pub fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::NotFound {
            code,
            message: message.into(),
        }
    }

    /// Constructs a `400 Bad Request` error.
    #[must_use]
    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::BadRequest {
            code,
            message: message.into(),
        }
    }

    /// Constructs a `413 Payload Too Large` error.
    #[must_use]
    pub fn payload_too_large(code: &'static str, message: impl Into<String>) -> Self {
        Self::PayloadTooLarge {
            code,
            message: message.into(),
        }
    }
}

impl From<DbError> for EmailIngestError {
    fn from(err: DbError) -> Self {
        Self::Storage(err.to_string())
    }
}

impl From<SyncError> for EmailIngestError {
    fn from(err: SyncError) -> Self {
        Self::Sync(err.to_string())
    }
}

impl IntoResponse for EmailIngestError {
    fn into_response(self) -> Response {
        match self {
            Self::Auth(err) => err.into_response(),
            Self::Unauthorized { code, message } => (
                StatusCode::UNAUTHORIZED,
                Json(EmailErrorBody {
                    code: code.to_string(),
                    message,
                }),
            )
                .into_response(),
            Self::Forbidden { code, message } => (
                StatusCode::FORBIDDEN,
                Json(EmailErrorBody {
                    code: code.to_string(),
                    message,
                }),
            )
                .into_response(),
            Self::NotFound { code, message } => (
                StatusCode::NOT_FOUND,
                Json(EmailErrorBody {
                    code: code.to_string(),
                    message,
                }),
            )
                .into_response(),
            Self::BadRequest { code, message } => (
                StatusCode::BAD_REQUEST,
                Json(EmailErrorBody {
                    code: code.to_string(),
                    message,
                }),
            )
                .into_response(),
            Self::PayloadTooLarge { code, message } => (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(EmailErrorBody {
                    code: code.to_string(),
                    message,
                }),
            )
                .into_response(),
            Self::Crypto(message) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(EmailErrorBody {
                    code: "crypto_error".to_string(),
                    message,
                }),
            )
                .into_response(),
            Self::Storage(message) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(EmailErrorBody {
                    code: "storage_error".to_string(),
                    message,
                }),
            )
                .into_response(),
            Self::Sync(message) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(EmailErrorBody {
                    code: "sync_error".to_string(),
                    message,
                }),
            )
                .into_response(),
            Self::Imap(message) => (
                StatusCode::BAD_GATEWAY,
                Json(EmailErrorBody {
                    code: "imap_error".to_string(),
                    message,
                }),
            )
                .into_response(),
        }
    }
}
