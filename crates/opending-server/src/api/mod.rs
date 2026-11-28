//! Public OpenAPI v3.1 REST API (`/api/v1/*`), per-PAT/per-IP rate limiting,
//! bounded `Idempotency-Key` response caching, and interactive API docs.

pub mod error;
pub mod idempotency;
pub mod openapi;
pub mod rate_limit;
pub mod routes;

#[cfg(test)]
mod tests;

pub use error::ApiError;
pub use idempotency::{
    CachedIdempotentResponse, DEFAULT_IDEMPOTENCY_MAX_ENTRIES, DEFAULT_IDEMPOTENCY_TTL,
    IDEMPOTENCY_KEY_HEADER, IdempotencyScopeKey, IdempotencyStore, MAX_IDEMPOTENCY_KEY_LEN,
};
pub use openapi::{
    ENABLE_API_DOCS_ENV, api_docs_enabled_from_env, api_docs_enabled_from_lookup, api_docs_html,
    openapi_spec,
};
pub use rate_limit::{
    ApiRateLimitConfig, ApiRateLimiter, DEFAULT_IP_RATE_LIMIT, DEFAULT_MAX_BUCKETS,
    DEFAULT_PAT_RATE_LIMIT, DEFAULT_RATE_LIMIT_WINDOW_SECS, RATE_LIMIT_IP_ENV, RATE_LIMIT_PAT_ENV,
    RATE_LIMIT_WINDOW_SECS_ENV, RateLimitDecision, RateLimitKey, X_RATELIMIT_LIMIT,
    X_RATELIMIT_REMAINING, X_RATELIMIT_RESET, api_rate_limit_middleware,
};
pub use routes::{
    AreaPatchRequest, AreaWriteRequest, CaptureExternalRefInput, EvaluateViewQuery,
    HeadingPatchRequest, HeadingWriteRequest, InboxCaptureRequest, InboxCaptureResponse,
    ItemsResponse, ListHeadingsQuery, ListProjectsQuery, ListTasksQuery, ProjectPatchRequest,
    ProjectWriteRequest, SearchQueryParams, TagPatchRequest, TagWriteRequest, TaskMoveRequest,
    TaskPatchRequest, TaskPlanRequest, TaskWriteRequest, api_router,
};

/// Shared runtime state for the public REST API middleware and handlers.
#[derive(Debug, Clone)]
pub struct ApiState {
    /// Bounded per-PAT and per-IP token-bucket rate limiter.
    pub rate_limiter: ApiRateLimiter,
    /// Bounded TTL/LRU `Idempotency-Key` response store.
    pub idempotency: IdempotencyStore,
    /// Whether `GET /api/v1/docs` HTML documentation page is enabled (`OPENDING_ENABLE_API_DOCS`).
    pub enable_docs: bool,
}

impl Default for ApiState {
    fn default() -> Self {
        Self {
            rate_limiter: ApiRateLimiter::new(ApiRateLimitConfig::from_env()),
            idempotency: IdempotencyStore::default(),
            enable_docs: api_docs_enabled_from_env(),
        }
    }
}

impl ApiState {
    /// Constructs a new [`ApiState`] with explicit rate-limit settings and docs toggle.
    #[must_use]
    pub fn new(rate_limit: ApiRateLimitConfig, enable_docs: bool) -> Self {
        Self {
            rate_limiter: ApiRateLimiter::new(rate_limit),
            idempotency: IdempotencyStore::default(),
            enable_docs,
        }
    }
}
