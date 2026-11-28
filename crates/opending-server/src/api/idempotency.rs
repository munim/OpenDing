//! Bounded TTL + LRU `Idempotency-Key` response cache scoped per `(user_id, method, path, key)`.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::header::{CONTENT_TYPE, HeaderName};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use opending_core::UserId;

use crate::api::error::ApiError;

/// Canonical `Idempotency-Key` HTTP request header.
pub const IDEMPOTENCY_KEY_HEADER: HeaderName = HeaderName::from_static("idempotency-key");

/// Default maximum number of cached idempotent responses.
pub const DEFAULT_IDEMPOTENCY_MAX_ENTRIES: usize = 4_096;
/// Default TTL for cached idempotent responses (24 hours).
pub const DEFAULT_IDEMPOTENCY_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Maximum accepted length of an `Idempotency-Key` header value in bytes.
pub const MAX_IDEMPOTENCY_KEY_LEN: usize = 256;

/// Composite cache key scoping idempotency keys strictly per user, method, and endpoint path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IdempotencyScopeKey {
    /// Authenticated user owning this idempotency entry.
    pub user_id: UserId,
    /// Uppercase HTTP method (e.g. `"POST"`).
    pub method: String,
    /// Canonical endpoint path (e.g. `"/api/v1/inbox/capture"`).
    pub path: String,
    /// Caller-provided `Idempotency-Key` value.
    pub key: String,
}

impl IdempotencyScopeKey {
    /// Constructs a new [`IdempotencyScopeKey`].
    #[must_use]
    pub fn new(user_id: UserId, method: &str, path: &str, key: String) -> Self {
        Self {
            user_id,
            method: method.to_ascii_uppercase(),
            path: path.to_string(),
            key,
        }
    }
}

/// Cached HTTP response returned verbatim on idempotent retries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedIdempotentResponse {
    /// HTTP status code (e.g. `201`).
    pub status: u16,
    /// Response `Content-Type` header value.
    pub content_type: String,
    /// Serialized response body bytes.
    pub body: Vec<u8>,
}

impl CachedIdempotentResponse {
    /// Constructs a JSON cached response.
    #[must_use]
    pub fn json(status: StatusCode, body: Vec<u8>) -> Self {
        Self {
            status: status.as_u16(),
            content_type: "application/json".to_string(),
            body,
        }
    }

    /// Converts this cached record into an Axum HTTP [`Response`].
    #[must_use]
    pub fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::OK);
        let mut builder = Response::builder().status(status);
        if let Ok(ct) = HeaderValue::from_str(&self.content_type) {
            builder = builder.header(CONTENT_TYPE, ct);
        }
        builder
            .body(Body::from(self.body))
            .unwrap_or_else(|_| Response::new(Body::empty()))
    }
}

#[derive(Debug, Clone)]
struct StoredEntry {
    response: CachedIdempotentResponse,
    inserted_at: Instant,
}

#[derive(Debug, Default)]
struct StoreInner {
    map: HashMap<IdempotencyScopeKey, StoredEntry>,
    lru: VecDeque<IdempotencyScopeKey>,
}

/// Thread-safe, bounded TTL + LRU cache for HTTP `Idempotency-Key` deduplication.
#[derive(Debug, Clone)]
pub struct IdempotencyStore {
    max_entries: usize,
    ttl: Duration,
    inner: Arc<Mutex<StoreInner>>,
}

impl Default for IdempotencyStore {
    fn default() -> Self {
        Self::new(DEFAULT_IDEMPOTENCY_MAX_ENTRIES, DEFAULT_IDEMPOTENCY_TTL)
    }
}

impl IdempotencyStore {
    /// Creates a new [`IdempotencyStore`] bounded to `max_entries` with expiration `ttl`.
    #[must_use]
    pub fn new(max_entries: usize, ttl: Duration) -> Self {
        Self {
            max_entries: max_entries.max(1),
            ttl,
            inner: Arc::new(Mutex::new(StoreInner::default())),
        }
    }

    /// Returns the number of cached entries currently held (for diagnostics/tests).
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .map
            .len()
    }

    /// Returns `true` when no entries are cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Looks up a cached response for `key`, pruning expired entries and updating LRU recency.
    #[must_use]
    pub fn get(&self, key: &IdempotencyScopeKey) -> Option<CachedIdempotentResponse> {
        self.get_at(key, Instant::now())
    }

    /// Deterministic lookup with explicit `now` timestamp.
    #[must_use]
    pub fn get_at(
        &self,
        key: &IdempotencyScopeKey,
        now: Instant,
    ) -> Option<CachedIdempotentResponse> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let expired = guard
            .map
            .get(key)
            .is_some_and(|entry| now.saturating_duration_since(entry.inserted_at) >= self.ttl);
        if expired {
            guard.map.remove(key);
            guard.lru.retain(|k| k != key);
            return None;
        }
        let resp = guard.map.get(key)?.response.clone();
        guard.lru.retain(|k| k != key);
        guard.lru.push_back(key.clone());
        Some(resp)
    }

    /// Inserts `response` under `key`, evicting expired or least-recently-used entries when full.
    pub fn insert(&self, key: IdempotencyScopeKey, response: CachedIdempotentResponse) {
        self.insert_at(key, response, Instant::now());
    }

    /// Deterministic insert with explicit `now` timestamp.
    pub fn insert_at(
        &self,
        key: IdempotencyScopeKey,
        response: CachedIdempotentResponse,
        now: Instant,
    ) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());

        if guard.map.contains_key(&key) {
            guard.lru.retain(|k| k != &key);
        } else if guard.map.len() >= self.max_entries {
            // First prune expired entries.
            let ttl = self.ttl;
            let expired_keys: Vec<IdempotencyScopeKey> = guard
                .map
                .iter()
                .filter(|(_, entry)| now.saturating_duration_since(entry.inserted_at) >= ttl)
                .map(|(k, _)| k.clone())
                .collect();
            for exp in expired_keys {
                guard.map.remove(&exp);
                guard.lru.retain(|k| k != &exp);
            }
            // Evict least-recently-used entries if still at capacity.
            while guard.map.len() >= self.max_entries {
                let Some(oldest) = guard.lru.pop_front() else {
                    break;
                };
                guard.map.remove(&oldest);
            }
        }

        guard.map.insert(
            key.clone(),
            StoredEntry {
                response,
                inserted_at: now,
            },
        );
        guard.lru.push_back(key);
    }
}

/// Extracts and validates an optional `Idempotency-Key` header from request headers.
pub fn extract_idempotency_key(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let Some(raw) = headers.get(&IDEMPOTENCY_KEY_HEADER) else {
        return Ok(None);
    };
    let val = raw
        .to_str()
        .map_err(|_| {
            ApiError::bad_request(
                "invalid_idempotency_key",
                "Idempotency-Key header must be valid ASCII/UTF-8",
            )
        })?
        .trim();
    if val.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_idempotency_key",
            "Idempotency-Key header must not be empty",
        ));
    }
    if val.len() > MAX_IDEMPOTENCY_KEY_LEN {
        return Err(ApiError::bad_request(
            "invalid_idempotency_key",
            format!("Idempotency-Key exceeds maximum length of {MAX_IDEMPOTENCY_KEY_LEN} bytes"),
        ));
    }
    Ok(Some(val.to_string()))
}
