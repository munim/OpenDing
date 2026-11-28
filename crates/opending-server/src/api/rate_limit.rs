//! Bounded per-PAT (`token_id`) and per-IP token-bucket rate limiter and Axum middleware.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::{AUTHORIZATION, HeaderName, RETRY_AFTER};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use uuid::Uuid;

use crate::app::AppState;
use crate::auth::ApiErrorBody;
use crate::auth::crypto::{is_valid_pat_format, sha256_hex};
use crate::auth::extractor::ClientIp;

/// Standard rate limit capacity header (`X-RateLimit-Limit`).
pub const X_RATELIMIT_LIMIT: HeaderName = HeaderName::from_static("x-ratelimit-limit");
/// Standard rate limit remaining tokens header (`X-RateLimit-Remaining`).
pub const X_RATELIMIT_REMAINING: HeaderName = HeaderName::from_static("x-ratelimit-remaining");
/// Standard rate limit reset Unix epoch seconds header (`X-RateLimit-Reset`).
pub const X_RATELIMIT_RESET: HeaderName = HeaderName::from_static("x-ratelimit-reset");

/// Environment variable configuring the per-PAT request limit per window.
pub const RATE_LIMIT_PAT_ENV: &str = "OPENDING_API_RATE_LIMIT_PAT";
/// Environment variable configuring the per-IP request limit per window.
pub const RATE_LIMIT_IP_ENV: &str = "OPENDING_API_RATE_LIMIT_IP";
/// Environment variable configuring the token-bucket refill window in seconds.
pub const RATE_LIMIT_WINDOW_SECS_ENV: &str = "OPENDING_API_RATE_LIMIT_WINDOW_SECS";

/// Default per-PAT token-bucket capacity per window.
pub const DEFAULT_PAT_RATE_LIMIT: u32 = 300;
/// Default per-IP token-bucket capacity per window.
pub const DEFAULT_IP_RATE_LIMIT: u32 = 600;
/// Default token-bucket refill window duration in seconds.
pub const DEFAULT_RATE_LIMIT_WINDOW_SECS: u64 = 60;
/// Default upper bound on tracked rate-limit buckets in memory.
pub const DEFAULT_MAX_BUCKETS: usize = 16_384;

/// Token-bucket configuration for REST API rate limiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiRateLimitConfig {
    /// Maximum burst/requests per window per PAT (`token_id`).
    pub pat_limit: u32,
    /// Refill window in seconds for PAT buckets.
    pub pat_window_secs: u64,
    /// Maximum burst/requests per window per client IP (non-PAT / anonymous requests).
    pub ip_limit: u32,
    /// Refill window in seconds for IP buckets.
    pub ip_window_secs: u64,
    /// Maximum number of concurrent buckets kept in memory.
    pub max_buckets: usize,
}

impl Default for ApiRateLimitConfig {
    fn default() -> Self {
        Self {
            pat_limit: DEFAULT_PAT_RATE_LIMIT,
            pat_window_secs: DEFAULT_RATE_LIMIT_WINDOW_SECS,
            ip_limit: DEFAULT_IP_RATE_LIMIT,
            ip_window_secs: DEFAULT_RATE_LIMIT_WINDOW_SECS,
            max_buckets: DEFAULT_MAX_BUCKETS,
        }
    }
}

impl ApiRateLimitConfig {
    /// Loads rate-limit settings from environment variables with safe defaults.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Loads rate-limit settings via a custom lookup function.
    #[must_use]
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut cfg = Self::default();
        if let Some(raw) = lookup(RATE_LIMIT_PAT_ENV)
            && let Ok(val) = raw.trim().parse::<u32>()
            && val > 0
        {
            cfg.pat_limit = val;
        }
        if let Some(raw) = lookup(RATE_LIMIT_IP_ENV)
            && let Ok(val) = raw.trim().parse::<u32>()
            && val > 0
        {
            cfg.ip_limit = val;
        }
        if let Some(raw) = lookup(RATE_LIMIT_WINDOW_SECS_ENV)
            && let Ok(val) = raw.trim().parse::<u64>()
            && val > 0
        {
            cfg.pat_window_secs = val;
            cfg.ip_window_secs = val;
        }
        cfg
    }
}

/// Principal bucket key for rate limiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RateLimitKey {
    /// Authenticated Personal Access Token ID.
    Pat(Uuid),
    /// Peer IP address (session cookie or unauthenticated caller).
    Ip(IpAddr),
}

/// Outcome of checking and consuming a token from the rate limiter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitDecision {
    /// Whether the request is allowed to proceed.
    pub allowed: bool,
    /// Configured bucket capacity (`X-RateLimit-Limit`).
    pub limit: u32,
    /// Remaining integer tokens after this request (`X-RateLimit-Remaining`).
    pub remaining: u32,
    /// Unix epoch seconds when the bucket resets/refills (`X-RateLimit-Reset`).
    pub reset_epoch_secs: u64,
    /// Suggested retry delay in seconds when `allowed == false`.
    pub retry_after_secs: u64,
}

#[derive(Debug, Clone, Copy)]
struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
    last_seen: Instant,
}

/// Bounded in-memory token-bucket rate limiter keyed by PAT ID or IP address.
#[derive(Debug, Clone)]
pub struct ApiRateLimiter {
    config: ApiRateLimitConfig,
    buckets: Arc<Mutex<HashMap<RateLimitKey, TokenBucket>>>,
}

impl Default for ApiRateLimiter {
    fn default() -> Self {
        Self::new(ApiRateLimitConfig::default())
    }
}

impl ApiRateLimiter {
    /// Creates a new [`ApiRateLimiter`] with the specified [`ApiRateLimitConfig`].
    #[must_use]
    pub fn new(config: ApiRateLimitConfig) -> Self {
        let sanitized = ApiRateLimitConfig {
            pat_limit: config.pat_limit.max(1),
            pat_window_secs: config.pat_window_secs.max(1),
            ip_limit: config.ip_limit.max(1),
            ip_window_secs: config.ip_window_secs.max(1),
            max_buckets: config.max_buckets.max(1),
        };
        Self {
            config: sanitized,
            buckets: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Returns the active [`ApiRateLimitConfig`].
    #[must_use]
    pub const fn config(&self) -> ApiRateLimitConfig {
        self.config
    }

    /// Returns the current number of tracked buckets (for diagnostics/tests).
    #[must_use]
    pub fn bucket_count(&self) -> usize {
        self.buckets.lock().unwrap_or_else(|p| p.into_inner()).len()
    }

    /// Consumes 1 token for `key` if available and returns the resulting [`RateLimitDecision`].
    #[must_use]
    pub fn check(&self, key: RateLimitKey) -> RateLimitDecision {
        self.check_at(key, Instant::now(), now_epoch_secs())
    }

    /// Deterministic test hook allowing explicit timestamps.
    #[must_use]
    pub fn check_at(&self, key: RateLimitKey, now: Instant, now_unix: u64) -> RateLimitDecision {
        let (limit, window_secs) = match key {
            RateLimitKey::Pat(_) => (self.config.pat_limit, self.config.pat_window_secs),
            RateLimitKey::Ip(_) => (self.config.ip_limit, self.config.ip_window_secs),
        };
        let capacity = f64::from(limit);
        let refill_rate = capacity / (window_secs as f64);

        let mut guard = self.buckets.lock().unwrap_or_else(|p| p.into_inner());

        if !guard.contains_key(&key) && guard.len() >= self.config.max_buckets {
            let max_idle = Duration::from_secs(
                self.config
                    .pat_window_secs
                    .max(self.config.ip_window_secs)
                    .saturating_mul(2),
            );
            guard.retain(|_, b| now.saturating_duration_since(b.last_seen) < max_idle);
            if guard.len() >= self.config.max_buckets
                && let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, b)| b.last_seen)
                    .map(|(k, _)| *k)
            {
                guard.remove(&oldest_key);
            }
        }

        let entry = guard.entry(key).or_insert(TokenBucket {
            tokens: capacity,
            last_refill: now,
            last_seen: now,
        });

        let elapsed_secs = now
            .saturating_duration_since(entry.last_refill)
            .as_secs_f64();
        if elapsed_secs > 0.0 {
            entry.tokens = (entry.tokens + elapsed_secs * refill_rate).min(capacity);
            entry.last_refill = now;
        }
        entry.last_seen = now;

        if entry.tokens >= 1.0 {
            entry.tokens -= 1.0;
            let remaining = (entry.tokens.floor() as u32).min(limit);
            let deficit = (capacity - entry.tokens).max(0.0);
            let secs_to_full = (deficit / refill_rate).ceil() as u64;
            let reset_epoch_secs = now_unix.saturating_add(secs_to_full.max(1));
            RateLimitDecision {
                allowed: true,
                limit,
                remaining,
                reset_epoch_secs,
                retry_after_secs: 0,
            }
        } else {
            let needed = (1.0 - entry.tokens).max(0.0);
            let retry_after_secs = ((needed / refill_rate).ceil() as u64).max(1);
            let reset_epoch_secs = now_unix.saturating_add(retry_after_secs);
            RateLimitDecision {
                allowed: false,
                limit,
                remaining: 0,
                reset_epoch_secs,
                retry_after_secs,
            }
        }
    }
}

/// Applies `X-RateLimit-*` headers to an HTTP response.
pub fn attach_rate_limit_headers(resp: &mut Response, decision: RateLimitDecision) {
    if let Ok(v) = HeaderValue::from_str(&decision.limit.to_string()) {
        resp.headers_mut().insert(X_RATELIMIT_LIMIT, v);
    }
    if let Ok(v) = HeaderValue::from_str(&decision.remaining.to_string()) {
        resp.headers_mut().insert(X_RATELIMIT_REMAINING, v);
    }
    if let Ok(v) = HeaderValue::from_str(&decision.reset_epoch_secs.to_string()) {
        resp.headers_mut().insert(X_RATELIMIT_RESET, v);
    }
}

/// Axum middleware enforcing per-PAT (`token_id`) and per-IP token-bucket rate limits
/// across `/api/v1/*` REST routes.
pub async fn api_rate_limit_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let (bearer_hash, peer_ip) = extract_rate_limit_parts(&req);
    let key = resolve_rate_limit_key(&state, bearer_hash, peer_ip).await;
    let decision = state.api.rate_limiter.check(key);

    if !decision.allowed {
        let body = ApiErrorBody {
            code: "rate_limited".to_string(),
            message: "API rate limit exceeded; retry after reset".to_string(),
            details: Some(json!({
                "limit": decision.limit,
                "remaining": decision.remaining,
                "reset": decision.reset_epoch_secs,
                "retry_after_secs": decision.retry_after_secs,
            })),
        };
        let mut resp = (StatusCode::TOO_MANY_REQUESTS, Json(body)).into_response();
        attach_rate_limit_headers(&mut resp, decision);
        if let Ok(v) = HeaderValue::from_str(&decision.retry_after_secs.to_string()) {
            resp.headers_mut().insert(RETRY_AFTER, v);
        }
        return resp;
    }

    let mut resp = next.run(req).await;
    attach_rate_limit_headers(&mut resp, decision);
    resp
}

fn extract_rate_limit_parts(req: &Request) -> (Option<String>, IpAddr) {
    let bearer_hash = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.trim().split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim())
        .filter(|token| is_valid_pat_format(token))
        .map(|token| sha256_hex(token.as_bytes()));

    let peer_ip = req
        .extensions()
        .get::<ClientIp>()
        .map(|c| c.0)
        .or_else(|| {
            req.extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .map(|ci| ci.0.ip())
        })
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));

    (bearer_hash, peer_ip)
}

async fn resolve_rate_limit_key(
    state: &AppState,
    bearer_hash: Option<String>,
    peer_ip: IpAddr,
) -> RateLimitKey {
    if let Some(hash) = bearer_hash
        && let Ok(Some(pat)) = state.auth.repo.get_pat_by_token_hash(&hash).await
    {
        return RateLimitKey::Pat(pat.id);
    }
    RateLimitKey::Ip(peer_ip)
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
