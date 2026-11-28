//! Low-cardinality Prometheus metrics registry, access-control config, and route normalization.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;
use subtle::ConstantTimeEq;

use crate::auth::crypto::sha256_bytes;
use crate::config::ConfigError;

/// Environment variable configuring the static bearer token required for public `GET /metrics`.
pub const METRICS_TOKEN_ENV: &str = "OPENDING_METRICS_TOKEN";
/// Environment variable configuring an optional dedicated loopback bind address for `GET /metrics`.
pub const METRICS_BIND_ENV: &str = "OPENDING_METRICS_BIND";
/// Prometheus text exposition format 0.0.4 media type.
pub const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Standard Prometheus HTTP request latency histogram buckets (seconds).
pub const HTTP_DURATION_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

/// Hard upper bound on distinct labeled HTTP series to prevent accidental cardinality explosion.
const MAX_LABELED_SERIES: usize = 512;

/// Access-control configuration for the Prometheus `/metrics` endpoint.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct MetricsConfig {
    /// Optional Bearer token enabling authenticated `GET /metrics` on the public HTTP port.
    pub token: Option<String>,
    /// Optional dedicated listener address (e.g. `127.0.0.1:9090`) serving `/metrics`.
    pub bind_addr: Option<SocketAddr>,
}

impl fmt::Debug for MetricsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MetricsConfig")
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("bind_addr", &self.bind_addr)
            .finish()
    }
}

impl MetricsConfig {
    /// Loads [`MetricsConfig`] from process environment variables.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Loads [`MetricsConfig`] using a custom lookup closure (deterministic in tests).
    pub fn from_lookup<F>(lookup: F) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let token = lookup(METRICS_TOKEN_ENV)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        let bind_addr = match lookup(METRICS_BIND_ENV).filter(|v| !v.trim().is_empty()) {
            Some(raw) => {
                let parsed =
                    raw.trim()
                        .parse::<SocketAddr>()
                        .map_err(|err| ConfigError::InvalidValue {
                            key: METRICS_BIND_ENV,
                            message: err.to_string(),
                        })?;
                Some(parsed)
            }
            None => None,
        };

        Ok(Self { token, bind_addr })
    }

    /// Returns `true` when `GET /metrics` is exposed on the public HTTP listener (requires token).
    #[must_use]
    pub fn is_public_metrics_enabled(&self) -> bool {
        self.token.is_some()
    }
}

/// Validates `Authorization: Bearer <token>` against `expected` in constant time using
/// [`subtle::ConstantTimeEq`] over SHA-256 digests so neither token bytes nor token length leak.
#[must_use]
pub fn authorize_metrics_bearer(expected: &str, headers: &HeaderMap) -> bool {
    let Some(raw) = headers
        .get(AUTHORIZATION)
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
    else {
        return false;
    };
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let (Some(prefix), Some(rest)) = (bytes.get(..7), bytes.get(7..)) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case(b"bearer ") {
        return false;
    }
    let Ok(rest_str) = std::str::from_utf8(rest) else {
        return false;
    };
    let provided = rest_str.trim();
    if provided.is_empty() {
        return false;
    }
    let provided_digest = sha256_bytes(provided.as_bytes());
    let expected_digest = sha256_bytes(expected.as_bytes());
    bool::from(provided_digest.ct_eq(&expected_digest))
}

#[derive(Debug, Clone)]
struct HistogramData {
    bucket_counts: Vec<u64>,
    sum: f64,
    count: u64,
}

impl HistogramData {
    fn new() -> Self {
        Self {
            bucket_counts: vec![0; HTTP_DURATION_BUCKETS.len()],
            sum: 0.0,
            count: 0,
        }
    }

    fn observe(&mut self, value_secs: f64) {
        let clamped = if value_secs.is_finite() && value_secs >= 0.0 {
            value_secs
        } else {
            0.0
        };
        for (idx, &bound) in HTTP_DURATION_BUCKETS.iter().enumerate() {
            if clamped <= bound {
                self.bucket_counts[idx] = self.bucket_counts[idx].saturating_add(1);
            }
        }
        self.sum += clamped;
        self.count = self.count.saturating_add(1);
    }
}

#[derive(Debug, Default)]
struct LabeledMetrics {
    http_requests_total: BTreeMap<(String, String, u16), u64>,
    http_request_duration_seconds: BTreeMap<(String, String), HistogramData>,
    sync_push_ops_total: BTreeMap<String, u64>,
    reminders_dispatched_total: BTreeMap<(String, String), u64>,
}

#[derive(Debug, Default)]
struct MetricsInner {
    labeled: Mutex<LabeledMetrics>,
    active_ws_connections: AtomicI64,
    webhooks_failed_total: AtomicU64,
    db_pool_connections: AtomicI64,
    backup_last_success_timestamp: AtomicI64,
    backup_failures_total: AtomicU64,
}

/// Thread-safe Prometheus metrics registry with strictly bounded, low-cardinality labels.
#[derive(Debug, Clone, Default)]
pub struct MetricsRegistry {
    inner: Arc<MetricsInner>,
}

impl MetricsRegistry {
    /// Creates a fresh zero-initialized [`MetricsRegistry`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a completed HTTP request count and duration observation.
    pub fn record_http_request(&self, method: &str, route: &str, status: u16, duration: Duration) {
        let method = normalize_http_method(method);
        let route = normalize_route_label(route);
        let duration_secs = duration.as_secs_f64();

        let mut guard = self
            .inner
            .labeled
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let req_key = (method.clone(), route.clone(), status);
        if guard.http_requests_total.contains_key(&req_key)
            || guard.http_requests_total.len() < MAX_LABELED_SERIES
        {
            let entry = guard.http_requests_total.entry(req_key).or_insert(0);
            *entry = entry.saturating_add(1);
        }

        let hist_key = (method, route);
        if guard.http_request_duration_seconds.contains_key(&hist_key)
            || guard.http_request_duration_seconds.len() < MAX_LABELED_SERIES
        {
            guard
                .http_request_duration_seconds
                .entry(hist_key)
                .or_insert_with(HistogramData::new)
                .observe(duration_secs);
        }
    }

    /// Increments `opending_sync_push_ops_total{outcome=...}` by `delta`.
    pub fn inc_sync_push_ops(&self, outcome: &str, delta: u64) {
        let outcome = normalize_low_cardinality_label(outcome);
        let mut guard = self
            .inner
            .labeled
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.sync_push_ops_total.contains_key(&outcome)
            || guard.sync_push_ops_total.len() < MAX_LABELED_SERIES
        {
            let entry = guard.sync_push_ops_total.entry(outcome).or_insert(0);
            *entry = entry.saturating_add(delta);
        }
    }

    /// Sets the `opending_active_ws_connections` gauge.
    pub fn set_active_ws_connections(&self, count: i64) {
        self.inner
            .active_ws_connections
            .store(count.max(0), Ordering::Relaxed);
    }

    /// Increments the `opending_active_ws_connections` gauge by 1.
    pub fn inc_active_ws_connections(&self) {
        self.inner
            .active_ws_connections
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Decrements the `opending_active_ws_connections` gauge by 1 (clamped at 0).
    pub fn dec_active_ws_connections(&self) {
        let mut cur = self.inner.active_ws_connections.load(Ordering::Relaxed);
        loop {
            let next = cur.saturating_sub(1).max(0);
            match self.inner.active_ws_connections.compare_exchange_weak(
                cur,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    /// Increments `opending_reminders_dispatched_total{channel=...,outcome=...}` by 1.
    pub fn inc_reminders_dispatched(&self, channel: &str, outcome: &str) {
        let key = (
            normalize_low_cardinality_label(channel),
            normalize_low_cardinality_label(outcome),
        );
        let mut guard = self
            .inner
            .labeled
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.reminders_dispatched_total.contains_key(&key)
            || guard.reminders_dispatched_total.len() < MAX_LABELED_SERIES
        {
            let entry = guard.reminders_dispatched_total.entry(key).or_insert(0);
            *entry = entry.saturating_add(1);
        }
    }

    /// Increments `opending_webhooks_failed_total` by `delta`.
    pub fn inc_webhooks_failed(&self, delta: u64) {
        self.inner
            .webhooks_failed_total
            .fetch_add(delta, Ordering::Relaxed);
    }

    /// Sets the `opending_db_pool_connections` gauge.
    pub fn set_db_pool_connections(&self, count: i64) {
        self.inner
            .db_pool_connections
            .store(count.max(0), Ordering::Relaxed);
    }

    /// Updates `opending_backup_last_success_timestamp` (Unix epoch seconds).
    pub fn record_backup_success(&self, unix_timestamp_secs: i64) {
        self.inner
            .backup_last_success_timestamp
            .store(unix_timestamp_secs.max(0), Ordering::Relaxed);
    }

    /// Increments `opending_backup_failures_total` by `delta`.
    pub fn inc_backup_failures(&self, delta: u64) {
        self.inner
            .backup_failures_total
            .fetch_add(delta, Ordering::Relaxed);
    }

    /// Sets both backup metrics (`opending_backup_last_success_timestamp` and
    /// `opending_backup_failures_total`) from a backup service snapshot.
    pub fn set_backup_metrics(&self, last_success_timestamp: i64, failures_total: u64) {
        self.inner
            .backup_last_success_timestamp
            .store(last_success_timestamp.max(0), Ordering::Relaxed);
        self.inner
            .backup_failures_total
            .store(failures_total, Ordering::Relaxed);
    }

    /// Serializes all metrics in Prometheus text exposition format (`0.0.4`).
    #[must_use]
    pub fn render_prometheus(&self) -> String {
        let mut out = String::with_capacity(2048);

        let guard = self
            .inner
            .labeled
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        // 1. opending_http_requests_total
        out.push_str(
            "# HELP opending_http_requests_total Total HTTP requests handled by OpenDing server.\n",
        );
        out.push_str("# TYPE opending_http_requests_total counter\n");
        for ((method, route, status), count) in &guard.http_requests_total {
            let _ = writeln!(
                out,
                "opending_http_requests_total{{method=\"{}\",route=\"{}\",status=\"{status}\"}} {count}",
                escape_prom_label(method),
                escape_prom_label(route),
            );
        }

        // 2. opending_http_request_duration_seconds
        out.push_str(
            "# HELP opending_http_request_duration_seconds HTTP request latency in seconds.\n",
        );
        out.push_str("# TYPE opending_http_request_duration_seconds histogram\n");
        for ((method, route), hist) in &guard.http_request_duration_seconds {
            let m = escape_prom_label(method);
            let r = escape_prom_label(route);
            for (idx, &bound) in HTTP_DURATION_BUCKETS.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "opending_http_request_duration_seconds_bucket{{method=\"{m}\",route=\"{r}\",le=\"{bound}\"}} {}",
                    hist.bucket_counts[idx],
                );
            }
            let _ = writeln!(
                out,
                "opending_http_request_duration_seconds_bucket{{method=\"{m}\",route=\"{r}\",le=\"+Inf\"}} {}",
                hist.count,
            );
            let _ = writeln!(
                out,
                "opending_http_request_duration_seconds_sum{{method=\"{m}\",route=\"{r}\"}} {:.6}",
                hist.sum,
            );
            let _ = writeln!(
                out,
                "opending_http_request_duration_seconds_count{{method=\"{m}\",route=\"{r}\"}} {}",
                hist.count,
            );
        }

        // 3. opending_sync_push_ops_total
        out.push_str(
            "# HELP opending_sync_push_ops_total Total sync push operations processed by outcome.\n",
        );
        out.push_str("# TYPE opending_sync_push_ops_total counter\n");
        for (outcome, count) in &guard.sync_push_ops_total {
            let _ = writeln!(
                out,
                "opending_sync_push_ops_total{{outcome=\"{}\"}} {count}",
                escape_prom_label(outcome),
            );
        }

        // 4. opending_active_ws_connections
        let ws_conns = self.inner.active_ws_connections.load(Ordering::Relaxed);
        out.push_str(
            "# HELP opending_active_ws_connections Current number of active WebSocket/SSE connections.\n",
        );
        out.push_str("# TYPE opending_active_ws_connections gauge\n");
        let _ = writeln!(out, "opending_active_ws_connections {ws_conns}");

        // 5. opending_reminders_dispatched_total
        out.push_str(
            "# HELP opending_reminders_dispatched_total Total reminder deliveries attempted by channel and outcome.\n",
        );
        out.push_str("# TYPE opending_reminders_dispatched_total counter\n");
        for ((channel, outcome), count) in &guard.reminders_dispatched_total {
            let _ = writeln!(
                out,
                "opending_reminders_dispatched_total{{channel=\"{}\",outcome=\"{}\"}} {count}",
                escape_prom_label(channel),
                escape_prom_label(outcome),
            );
        }

        drop(guard);

        // 6. opending_webhooks_failed_total
        let webhooks_failed = self.inner.webhooks_failed_total.load(Ordering::Relaxed);
        out.push_str(
            "# HELP opending_webhooks_failed_total Total failed outbound webhook deliveries.\n",
        );
        out.push_str("# TYPE opending_webhooks_failed_total counter\n");
        let _ = writeln!(out, "opending_webhooks_failed_total {webhooks_failed}");

        // 7. opending_db_pool_connections
        let db_conns = self.inner.db_pool_connections.load(Ordering::Relaxed);
        out.push_str(
            "# HELP opending_db_pool_connections Configured/active database pool connections.\n",
        );
        out.push_str("# TYPE opending_db_pool_connections gauge\n");
        let _ = writeln!(out, "opending_db_pool_connections {db_conns}");

        // 8. opending_backup_last_success_timestamp
        let backup_ts = self
            .inner
            .backup_last_success_timestamp
            .load(Ordering::Relaxed);
        out.push_str(
            "# HELP opending_backup_last_success_timestamp Unix timestamp (seconds) of the last successful backup.\n",
        );
        out.push_str("# TYPE opending_backup_last_success_timestamp gauge\n");
        let _ = writeln!(out, "opending_backup_last_success_timestamp {backup_ts}");

        // 9. opending_backup_failures_total
        let backup_failures = self.inner.backup_failures_total.load(Ordering::Relaxed);
        out.push_str("# HELP opending_backup_failures_total Total failed backup attempts.\n");
        out.push_str("# TYPE opending_backup_failures_total counter\n");
        let _ = writeln!(out, "opending_backup_failures_total {backup_failures}");

        out
    }
}

/// Normalizes an arbitrary URL path into a low-cardinality route template (e.g.
/// `/api/v1/tasks/550e8400-e29b-41d4-a716-446655440000` -> `/api/v1/tasks/{id}`),
/// guaranteeing UUIDs, emails, PATs, numeric IDs, and arbitrary user strings never enter metrics.
#[must_use]
pub fn normalize_route_path(raw_path: &str) -> String {
    let path_only = raw_path
        .split('?')
        .next()
        .unwrap_or(raw_path)
        .split('#')
        .next()
        .unwrap_or(raw_path);

    if path_only.is_empty() || path_only == "/" {
        return "/".to_string();
    }

    let mut out = String::with_capacity(path_only.len());
    let mut prev_segment: Option<&str> = None;

    for seg in path_only.split('/').filter(|s| !s.is_empty()) {
        out.push('/');
        if is_template_placeholder(seg) {
            out.push_str(seg);
        } else if is_dynamic_or_sensitive_segment(seg, prev_segment) {
            out.push_str("{id}");
        } else {
            out.push_str(seg);
        }
        prev_segment = Some(seg);
    }

    if out.is_empty() { "/".to_string() } else { out }
}

/// Sanitizes an Axum `MatchedPath` template or fallback label to guarantee low cardinality.
#[must_use]
pub fn normalize_route_label(route: &str) -> String {
    if route == "/unmatched" {
        return "/unmatched".to_string();
    }
    normalize_route_path(route)
}

fn is_template_placeholder(seg: &str) -> bool {
    seg.starts_with('{')
        && seg.ends_with('}')
        && seg.len() >= 3
        && seg[1..seg.len() - 1]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_dynamic_or_sensitive_segment(seg: &str, prev_segment: Option<&str>) -> bool {
    // Tokens, emails, spaces, percent-encoded values, or long segments must always be normalized.
    if seg.starts_with("od_pat_")
        || seg.starts_with("od_inv_")
        || seg.contains('@')
        || seg.contains('%')
        || seg.contains(' ')
        || seg.len() > 32
    {
        return true;
    }

    // Standard UUIDs (with or without dashes).
    if uuid::Uuid::parse_str(seg).is_ok() {
        return true;
    }

    // Pure numeric IDs.
    if seg.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }

    // Long hex/base64-like opaque secrets (e.g., feed/invite tokens).
    if seg.len() >= 16 && seg.bytes().all(|b| b.is_ascii_hexdigit()) {
        return true;
    }

    // Dynamic parameter following known resource/token segments.
    if let Some(prev) = prev_segment
        && matches!(
            prev,
            "tasks"
                | "projects"
                | "areas"
                | "tags"
                | "headings"
                | "reminders"
                | "webhooks"
                | "members"
                | "invites"
                | "tokens"
                | "feeds"
                | "cal"
                | "inbox"
                | "users"
                | "sessions"
                | "deliveries"
                | "items"
                | "checklists"
        )
        && !is_known_static_subresource(seg)
    {
        return true;
    }

    // Only allow simple lowercase static route keywords (`v1`, `healthz`, `readyz`, `sync`, etc.).
    !seg.bytes().all(|b| {
        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_' || b == b'.'
    })
}

fn is_known_static_subresource(seg: &str) -> bool {
    matches!(
        seg,
        "push"
            | "pull"
            | "search"
            | "accept"
            | "revoke"
            | "complete"
            | "reopen"
            | "today"
            | "upcoming"
            | "inbox"
            | "logbook"
            | "anytime"
            | "someday"
            | "trash"
            | "export"
            | "import"
            | "subscribe"
            | "subscriptions"
            | "settings"
            | "verify"
            | "rotate"
            | "test"
            | "docs"
            | "openapi.json"
            | "batch"
            | "order"
            | "reorder"
            | "deliveries"
            | "invites"
            | "members"
            | "leave"
            | "checklists"
            | "reminders"
            | "tags"
            | "headings"
    )
}

fn normalize_http_method(method: &str) -> String {
    match method.trim().to_ascii_uppercase().as_str() {
        "GET" => "GET".to_string(),
        "POST" => "POST".to_string(),
        "PUT" => "PUT".to_string(),
        "PATCH" => "PATCH".to_string(),
        "DELETE" => "DELETE".to_string(),
        "HEAD" => "HEAD".to_string(),
        "OPTIONS" => "OPTIONS".to_string(),
        _ => "OTHER".to_string(),
    }
}

fn normalize_low_cardinality_label(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .take(32)
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_' || *c == '-')
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

fn escape_prom_label(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            other => escaped.push(other),
        }
    }
    escaped
}
