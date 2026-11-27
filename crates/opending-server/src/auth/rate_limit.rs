//! Bounded sliding-window rate limiter for per-IP and per-account login brute-force protection.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::auth::error::AuthError;

/// Configuration for the login brute-force rate limiter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitConfig {
    /// Maximum failed login attempts allowed per IP within `window_secs`.
    pub max_ip_attempts: u32,
    /// Maximum failed login attempts allowed per account within `window_secs`.
    pub max_account_attempts: u32,
    /// Sliding window length in seconds.
    pub window_secs: u64,
    /// Upper bound on tracked keys per map (prevents unbounded memory growth).
    pub max_tracked_keys: usize,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            max_ip_attempts: 20,
            max_account_attempts: 5,
            window_secs: 60,
            max_tracked_keys: 10_000,
        }
    }
}

/// Thread-safe, bounded sliding-window rate limiter tracking both IP and account keys.
#[derive(Debug, Clone)]
pub struct LoginRateLimiter {
    config: RateLimitConfig,
    inner: Arc<Mutex<RateLimiterInner>>,
}

#[derive(Debug, Default)]
struct RateLimiterInner {
    ip_buckets: HashMap<String, VecDeque<Instant>>,
    account_buckets: HashMap<String, VecDeque<Instant>>,
}

impl LoginRateLimiter {
    /// Creates a new [`LoginRateLimiter`] with the provided configuration.
    #[must_use]
    pub fn new(config: RateLimitConfig) -> Self {
        Self {
            config,
            inner: Arc::new(Mutex::new(RateLimiterInner::default())),
        }
    }

    /// Checks whether an authentication attempt for `(ip, account)` is currently allowed.
    ///
    /// Returns [`AuthError::RateLimited`] (`429 Too Many Requests`) if either the IP bucket
    /// or the account bucket has reached its configured sliding-window threshold.
    pub fn check(&self, ip: Option<&str>, account: Option<&str>) -> Result<(), AuthError> {
        let now = Instant::now();
        let window = Duration::from_secs(self.config.window_secs.max(1));
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(ip_key) = ip.map(str::trim).filter(|s| !s.is_empty())
            && let Some(retry_after) = bucket_retry_after(
                &mut guard.ip_buckets,
                ip_key,
                self.config.max_ip_attempts,
                now,
                window,
            )
        {
            return Err(AuthError::rate_limited(
                retry_after,
                "too many authentication attempts from this IP address",
            ));
        }

        if let Some(acct_key) = account.map(normalize_account_key).filter(|s| !s.is_empty())
            && let Some(retry_after) = bucket_retry_after(
                &mut guard.account_buckets,
                &acct_key,
                self.config.max_account_attempts,
                now,
                window,
            )
        {
            return Err(AuthError::rate_limited(
                retry_after,
                "too many failed login attempts for this account",
            ));
        }

        Ok(())
    }

    /// Records a failed authentication attempt against both IP and account buckets.
    pub fn record_failure(&self, ip: Option<&str>, account: Option<&str>) {
        let now = Instant::now();
        let window = Duration::from_secs(self.config.window_secs.max(1));
        let max_keys = self.config.max_tracked_keys.max(1);
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(ip_key) = ip.map(str::trim).filter(|s| !s.is_empty()) {
            push_event(
                &mut guard.ip_buckets,
                ip_key.to_string(),
                now,
                window,
                max_keys,
            );
        }
        if let Some(acct_key) = account.map(normalize_account_key).filter(|s| !s.is_empty()) {
            push_event(&mut guard.account_buckets, acct_key, now, window, max_keys);
        }
    }

    /// Clears the per-account failure bucket after a successful authentication.
    pub fn record_success(&self, account: &str) {
        let acct_key = normalize_account_key(account);
        if acct_key.is_empty() {
            return;
        }
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.account_buckets.remove(&acct_key);
    }

    /// Returns the current number of tracked IP and account keys (useful for bounded-memory tests).
    #[must_use]
    pub fn tracked_counts(&self) -> (usize, usize) {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (guard.ip_buckets.len(), guard.account_buckets.len())
    }
}

fn normalize_account_key(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

fn prune_bucket(bucket: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while let Some(&front) = bucket.front() {
        if now.saturating_duration_since(front) >= window {
            bucket.pop_front();
        } else {
            break;
        }
    }
}

fn bucket_retry_after(
    map: &mut HashMap<String, VecDeque<Instant>>,
    key: &str,
    limit: u32,
    now: Instant,
    window: Duration,
) -> Option<u64> {
    if limit == 0 {
        return Some(window.as_secs().max(1));
    }
    let bucket = map.get_mut(key)?;
    prune_bucket(bucket, now, window);
    if bucket.is_empty() {
        map.remove(key);
        return None;
    }
    if bucket.len() >= limit as usize {
        let oldest = bucket.front().copied().unwrap_or(now);
        let elapsed = now.saturating_duration_since(oldest);
        let remaining = window.saturating_sub(elapsed);
        return Some(remaining.as_secs().max(1));
    }
    None
}

fn push_event(
    map: &mut HashMap<String, VecDeque<Instant>>,
    key: String,
    now: Instant,
    window: Duration,
    max_keys: usize,
) {
    if !map.contains_key(&key) && map.len() >= max_keys {
        // First evict all expired buckets.
        map.retain(|_, bucket| {
            prune_bucket(bucket, now, window);
            !bucket.is_empty()
        });
        // If still at capacity, evict the bucket with the oldest most-recent event.
        if map.len() >= max_keys
            && let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, bucket)| bucket.back().copied().unwrap_or(now))
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
    }

    let bucket = map.entry(key).or_default();
    prune_bucket(bucket, now, window);
    bucket.push_back(now);
}
