//! Axum HTTP metrics middleware recording request counts and latencies with low-cardinality route labels.

use std::time::Instant;

use axum::extract::{MatchedPath, Request, State};
use axum::middleware::Next;
use axum::response::Response;

use crate::observability::ObservabilityState;

/// Axum middleware recording `opending_http_requests_total` and
/// `opending_http_request_duration_seconds` using Axum's [`MatchedPath`] template.
///
/// Must be installed as a `route_layer` (or around fallback handlers where `MatchedPath` is `None`)
/// so matched routes carry their template path (e.g. `/api/v1/tasks/{id}`) and unmatched paths
/// collapse safely to `/unmatched` without ever exposing UUIDs, emails, task titles, or tokens.
pub async fn http_metrics_middleware(
    State(obs): State<ObservabilityState>,
    req: Request,
    next: Next,
) -> Response {
    let method = req.method().as_str().to_string();
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| matched.as_str().to_string())
        .unwrap_or_else(|| "/unmatched".to_string());

    let start = Instant::now();
    let response = next.run(req).await;
    let elapsed = start.elapsed();

    obs.metrics
        .record_http_request(&method, &route, response.status().as_u16(), elapsed);

    response
}
