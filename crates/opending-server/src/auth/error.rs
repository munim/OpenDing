//! Structured authentication and authorization error types.

use axum::Json;
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::db::DbError;

/// Standard OpenDing JSON error response body matching `contracts/openapi.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    /// Machine-readable error code.
    pub code: String,
    /// Human-readable diagnostic message.
    pub message: String,
    /// Optional structured error details.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

/// Errors returned by authentication, MFA, OIDC, passkey, and PAT flows.
#[derive(Debug, Error)]
pub enum AuthError {
    /// Malformed request payload, invalid query parameter, or state mismatch.
    #[error("bad request ({code}): {message}")]
    BadRequest {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable message.
        message: String,
    },
    /// Missing, invalid, expired, or revoked credentials.
    #[error("unauthorized ({code}): {message}")]
    Unauthorized {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable message.
        message: String,
    },
    /// Authenticated caller lacks required scope, role, CSRF origin, or policy permission.
    #[error("forbidden ({code}): {message}")]
    Forbidden {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable message.
        message: String,
    },
    /// Target auth resource was not found.
    #[error("not found ({code}): {message}")]
    NotFound {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable message.
        message: String,
    },
    /// Uniqueness conflict (e.g. duplicate email, username, or passkey credential).
    #[error("conflict ({code}): {message}")]
    Conflict {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable message.
        message: String,
    },
    /// Too many failed authentication attempts from an IP or against an account.
    #[error("rate limited (retry after {retry_after_secs}s): {message}")]
    RateLimited {
        /// Seconds until the caller may retry.
        retry_after_secs: u64,
        /// Human-readable message.
        message: String,
    },
    /// Upstream identity provider returned an invalid or failed response.
    #[error("bad gateway ({code}): {message}")]
    BadGateway {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable message.
        message: String,
    },
    /// Optional auth subsystem (e.g. OIDC) is disabled or unavailable.
    #[error("service unavailable ({code}): {message}")]
    ServiceUnavailable {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable message.
        message: String,
    },
    /// Unexpected internal failure (sanitized before sending to HTTP clients).
    #[error("internal error: {0}")]
    Internal(String),
}

impl AuthError {
    /// Creates a `400 Bad Request` error.
    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::BadRequest {
            code,
            message: message.into(),
        }
    }

    /// Creates a `401 Unauthorized` error.
    pub fn unauthorized(code: &'static str, message: impl Into<String>) -> Self {
        Self::Unauthorized {
            code,
            message: message.into(),
        }
    }

    /// Creates a `403 Forbidden` error.
    pub fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self::Forbidden {
            code,
            message: message.into(),
        }
    }

    /// Creates a `404 Not Found` error.
    pub fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::NotFound {
            code,
            message: message.into(),
        }
    }

    /// Creates a `409 Conflict` error.
    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::Conflict {
            code,
            message: message.into(),
        }
    }

    /// Creates a `429 Too Many Requests` error.
    pub fn rate_limited(retry_after_secs: u64, message: impl Into<String>) -> Self {
        Self::RateLimited {
            retry_after_secs: retry_after_secs.max(1),
            message: message.into(),
        }
    }

    /// Creates a `502 Bad Gateway` error.
    pub fn bad_gateway(code: &'static str, message: impl Into<String>) -> Self {
        Self::BadGateway {
            code,
            message: message.into(),
        }
    }

    /// Creates a `503 Service Unavailable` error.
    pub fn service_unavailable(code: &'static str, message: impl Into<String>) -> Self {
        Self::ServiceUnavailable {
            code,
            message: message.into(),
        }
    }

    /// Returns the HTTP status code for this error.
    #[must_use]
    pub const fn status_code(&self) -> StatusCode {
        match self {
            Self::BadRequest { .. } => StatusCode::BAD_REQUEST,
            Self::Unauthorized { .. } => StatusCode::UNAUTHORIZED,
            Self::Forbidden { .. } => StatusCode::FORBIDDEN,
            Self::NotFound { .. } => StatusCode::NOT_FOUND,
            Self::Conflict { .. } => StatusCode::CONFLICT,
            Self::RateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
            Self::BadGateway { .. } => StatusCode::BAD_GATEWAY,
            Self::ServiceUnavailable { .. } => StatusCode::SERVICE_UNAVAILABLE,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        let status = self.status_code();
        match self {
            Self::RateLimited {
                retry_after_secs,
                message,
            } => {
                let body = ApiErrorBody {
                    code: "rate_limited".to_string(),
                    message,
                    details: Some(serde_json::json!({ "retry_after_secs": retry_after_secs })),
                };
                let mut resp = (status, Json(body)).into_response();
                if let Ok(val) = HeaderValue::from_str(&retry_after_secs.to_string()) {
                    resp.headers_mut().insert(RETRY_AFTER, val);
                }
                resp
            }
            Self::BadRequest { code, message }
            | Self::Unauthorized { code, message }
            | Self::Forbidden { code, message }
            | Self::NotFound { code, message }
            | Self::Conflict { code, message }
            | Self::BadGateway { code, message }
            | Self::ServiceUnavailable { code, message } => {
                let body = ApiErrorBody {
                    code: code.to_string(),
                    message,
                    details: None,
                };
                (status, Json(body)).into_response()
            }
            Self::Internal(_) => {
                let body = ApiErrorBody {
                    code: "internal_error".to_string(),
                    message: "internal authentication error".to_string(),
                    details: None,
                };
                (status, Json(body)).into_response()
            }
        }
    }
}

impl From<DbError> for AuthError {
    fn from(err: DbError) -> Self {
        match err {
            DbError::Conflict(_) => Self::conflict("conflict", "resource already exists"),
            DbError::NotFound(_) => Self::not_found("not_found", "requested resource not found"),
            DbError::InvalidInput(msg) => Self::bad_request("invalid_input", msg),
            other => Self::Internal(other.to_string()),
        }
    }
}
