//! Observability subsystem: structured logging with redaction, health/readiness probes,
//! low-cardinality Prometheus metrics, and HTTP instrumentation middleware.

pub mod logging;
pub mod metrics;
pub mod middleware;
pub mod probes;

#[cfg(test)]
mod tests;

use std::time::Instant;

pub use logging::{
    DEFAULT_LOG_FILTER, LOG_FORMAT_ENV, LOG_LEVEL_ENV, LogFormat, LoggingConfig, REDACTED,
    SENSITIVE_HEADERS, init_tracing, init_tracing_from_env, is_sensitive_header,
    redact_header_value, redact_headers, redact_sensitive_text, redact_uri,
};
pub use metrics::{
    HTTP_DURATION_BUCKETS, METRICS_BIND_ENV, METRICS_TOKEN_ENV, MetricsConfig, MetricsRegistry,
    PROMETHEUS_CONTENT_TYPE, authorize_metrics_bearer, normalize_route_label, normalize_route_path,
};
pub use middleware::http_metrics_middleware;
pub use probes::{
    HealthResponse, ReadyResponse, SERVER_VERSION, build_dedicated_metrics_router,
    dedicated_metrics_handler, healthz_handler, probes_router, public_metrics_handler,
    readyz_handler,
};

/// Shared runtime observability state attached to [`crate::app::AppState`].
#[derive(Debug, Clone)]
pub struct ObservabilityState {
    /// Monotonic process/state startup instant powering `/healthz` `uptime_s`.
    pub started_at: Instant,
    /// Prometheus metrics registry.
    pub metrics: MetricsRegistry,
    /// Access-control configuration for `/metrics`.
    pub metrics_config: MetricsConfig,
}

impl Default for ObservabilityState {
    fn default() -> Self {
        Self::new(MetricsConfig::default())
    }
}

impl ObservabilityState {
    /// Creates a new [`ObservabilityState`] with explicit [`MetricsConfig`].
    #[must_use]
    pub fn new(metrics_config: MetricsConfig) -> Self {
        Self {
            started_at: Instant::now(),
            metrics: MetricsRegistry::new(),
            metrics_config,
        }
    }

    /// Returns whole-second uptime since this state was created.
    #[must_use]
    pub fn uptime_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }
}
