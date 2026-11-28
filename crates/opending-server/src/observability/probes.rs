//! Health (`/healthz`), readiness (`/readyz`), and Prometheus (`/metrics`) HTTP handlers.

use std::sync::Arc;

use axum::extract::{FromRef, State};
use axum::http::header::{CONTENT_TYPE, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;

use crate::auth::ApiErrorBody;
use crate::db::Repository;
use crate::observability::ObservabilityState;
use crate::observability::logging::redact_sensitive_text;
use crate::observability::metrics::{PROMETHEUS_CONTENT_TYPE, authorize_metrics_bearer};

/// Crate version reported by `/healthz` and `/readyz`.
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Response body returned by `GET /healthz`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HealthResponse {
    /// Static `"ok"` liveness indicator.
    pub status: &'static str,
    /// Server crate version.
    pub version: &'static str,
    /// Process uptime in whole seconds.
    pub uptime_s: u64,
}

/// Response body returned by `GET /readyz`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReadyResponse {
    /// `"ready"` when database checks pass, `"not_ready"` otherwise.
    pub status: &'static str,
    /// `"ok"` when database connectivity and schema are healthy, `"error"` otherwise.
    pub database: &'static str,
    /// Server crate version (included on ready responses).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<&'static str>,
    /// Redacted error detail (included only on `503 Service Unavailable`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `GET /healthz`: lightweight process liveness probe.
pub async fn healthz_handler(
    State(obs): State<ObservabilityState>,
) -> (StatusCode, Json<HealthResponse>) {
    (
        StatusCode::OK,
        Json(HealthResponse {
            status: "ok",
            version: SERVER_VERSION,
            uptime_s: obs.uptime_secs(),
        }),
    )
}

/// `GET /readyz`: verifies database connectivity (`Repository::health_check`) and schema
/// migration readiness (`Repository::latest_server_seq`).
pub async fn readyz_handler(
    State(repo): State<Arc<dyn Repository>>,
) -> (StatusCode, Json<ReadyResponse>) {
    if let Err(err) = repo.health_check().await {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ReadyResponse {
                status: "not_ready",
                database: "error",
                version: None,
                error: Some(redact_sensitive_text(&err.to_string())),
            }),
        );
    }

    // Verify migrated schema tables are accessible.
    if let Err(err) = repo.latest_server_seq().await {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ReadyResponse {
                status: "not_ready",
                database: "error",
                version: None,
                error: Some(redact_sensitive_text(&err.to_string())),
            }),
        );
    }

    (
        StatusCode::OK,
        Json(ReadyResponse {
            status: "ready",
            database: "ok",
            version: Some(SERVER_VERSION),
            error: None,
        }),
    )
}

/// Public HTTP `GET /metrics` handler.
///
/// - Returns `404 Not Found` unless `OPENDING_METRICS_TOKEN` is configured (so metrics are
///   never accidentally exposed unauthenticated on the public HTTP port).
/// - When `OPENDING_METRICS_TOKEN` is set, requires `Authorization: Bearer <token>` verified
///   in constant time; returns `401 Unauthorized` otherwise.
pub async fn public_metrics_handler(
    State(obs): State<ObservabilityState>,
    headers: HeaderMap,
) -> Response {
    let Some(expected_token) = obs.metrics_config.token.as_deref() else {
        return (
            StatusCode::NOT_FOUND,
            Json(ApiErrorBody {
                code: "not_found".to_string(),
                message: "endpoint not found".to_string(),
                details: None,
            }),
        )
            .into_response();
    };

    if !authorize_metrics_bearer(expected_token, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            [(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"))],
            Json(ApiErrorBody {
                code: "unauthorized".to_string(),
                message: "valid bearer token required for /metrics".to_string(),
                details: None,
            }),
        )
            .into_response();
    }

    prometheus_response(&obs)
}

/// Dedicated loopback `GET /metrics` handler for `OPENDING_METRICS_BIND`.
pub async fn dedicated_metrics_handler(State(obs): State<ObservabilityState>) -> Response {
    prometheus_response(&obs)
}

fn prometheus_response(obs: &ObservabilityState) -> Response {
    let body = obs.metrics.render_prometheus();
    (
        StatusCode::OK,
        [(
            CONTENT_TYPE,
            HeaderValue::from_static(PROMETHEUS_CONTENT_TYPE),
        )],
        body,
    )
        .into_response()
}

/// Mounts `/healthz`, `/readyz`, and public `/metrics` onto a state-generic [`Router`].
pub fn probes_router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    ObservabilityState: FromRef<S>,
    Arc<dyn Repository>: FromRef<S>,
{
    Router::new()
        .route("/healthz", get(healthz_handler))
        .route("/readyz", get(readyz_handler))
        .route("/metrics", get(public_metrics_handler))
}

/// Builds the standalone [`Router`] served on the dedicated `OPENDING_METRICS_BIND` listener.
pub fn build_dedicated_metrics_router(obs: ObservabilityState) -> Router {
    Router::new()
        .route("/metrics", get(dedicated_metrics_handler))
        .with_state(obs)
}
