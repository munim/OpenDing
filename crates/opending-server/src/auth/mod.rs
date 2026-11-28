//! Authentication, identity, MFA (TOTP + WebAuthn passkeys), OIDC SSO, and scoped PATs.

pub mod crypto;
pub mod error;
pub mod extractor;
pub mod mfa;
pub mod oidc;
pub mod passkey;
pub mod rate_limit;
pub mod routes;
pub mod scopes;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opending_core::{Timestamp, UserId};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::admin_cli::AdminInviteStore;
use crate::auth::crypto::{Argon2Config, generate_session_token, now_timestamp};
use crate::auth::error::AuthError;
use crate::auth::oidc::{OidcProviderConfig, OidcService};
use crate::auth::passkey::{PasskeyChallengeStore, normalize_origin};
use crate::auth::rate_limit::{LoginRateLimiter, RateLimitConfig};
use crate::config::{DEFAULT_PUBLIC_URL, ServerConfig, SignupPolicy};
use crate::db::{Repository, UserSession};

pub use error::{ApiErrorBody, AuthError as Error};
pub use extractor::{
    AuthContext, ClientIp, RequireScope, SESSION_COOKIE_NAME, ScopeGuardState,
    require_scope_middleware,
};
pub use routes::{auth_router, router, tokens_router};
pub use scopes::{Scope, ScopeSet};

/// Default browser session TTL (14 days in seconds).
pub const DEFAULT_SESSION_TTL_SECS: u64 = 14 * 24 * 60 * 60;
/// Default minimum interval between asynchronous `last_used_at` writes per token/session.
pub const DEFAULT_LAST_USED_THROTTLE_SECS: u64 = 60;
/// Upper bound on tracked entries in the `last_used_at` write throttle map.
pub const MAX_LAST_USED_TRACKED_KEYS: usize = 10_000;

/// Authentication subsystem runtime configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthConfig {
    /// Externally visible base URL (drives CSRF allowed origin, cookie `Secure`, and WebAuthn RP ID).
    pub public_url: String,
    /// Human-readable Relying Party / TOTP issuer name.
    pub rp_name: String,
    /// Account registration policy (`OPENDING_ALLOW_SIGNUP=false|invite|open` or `OPENDING_SIGNUP_POLICY`).
    pub signup_policy: SignupPolicy,
    /// Static registration invite tokens accepted under `SignupPolicy::InviteOnly`.
    pub invite_tokens: Vec<String>,
    /// Additional allowed origins for CSRF and WebAuthn validation.
    pub cors_allowed_origins: Vec<String>,
    /// Session cookie lifetime in seconds.
    pub session_ttl_secs: u64,
    /// Whether to emit the `Secure` attribute on session cookies.
    pub cookie_secure: bool,
    /// Whether to trust `X-Forwarded-For` / `X-Real-Ip` headers for login rate limiting.
    pub trust_proxy_headers: bool,
    /// Argon2id password hashing parameters (defaults to OWASP recommendations).
    pub argon2: Argon2Config,
    /// Login brute-force rate limiter thresholds.
    pub rate_limit: RateLimitConfig,
    /// Minimum interval between async `last_used_at` database writes for a PAT/session.
    pub last_used_throttle_secs: u64,
    /// Optional external OIDC SSO provider configuration.
    pub oidc: Option<OidcProviderConfig>,
}

impl fmt::Debug for AuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthConfig")
            .field("public_url", &self.public_url)
            .field("rp_name", &self.rp_name)
            .field("signup_policy", &self.signup_policy)
            .field("invite_tokens_count", &self.invite_tokens.len())
            .field("cors_allowed_origins", &self.cors_allowed_origins)
            .field("session_ttl_secs", &self.session_ttl_secs)
            .field("cookie_secure", &self.cookie_secure)
            .field("trust_proxy_headers", &self.trust_proxy_headers)
            .field("argon2", &self.argon2)
            .field("rate_limit", &self.rate_limit)
            .field("last_used_throttle_secs", &self.last_used_throttle_secs)
            .field("oidc", &self.oidc)
            .finish()
    }
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            public_url: DEFAULT_PUBLIC_URL.to_string(),
            rp_name: "OpenDing".to_string(),
            signup_policy: SignupPolicy::Open,
            invite_tokens: Vec::new(),
            cors_allowed_origins: Vec::new(),
            session_ttl_secs: DEFAULT_SESSION_TTL_SECS,
            cookie_secure: false,
            trust_proxy_headers: false,
            argon2: Argon2Config::default(),
            rate_limit: RateLimitConfig::default(),
            last_used_throttle_secs: DEFAULT_LAST_USED_THROTTLE_SECS,
            oidc: None,
        }
    }
}

impl AuthConfig {
    /// Derives [`AuthConfig`] from a [`ServerConfig`].
    #[must_use]
    pub fn from_server_config(server: &ServerConfig) -> Self {
        let cookie_secure = server
            .public_url
            .to_ascii_lowercase()
            .starts_with("https://");
        Self {
            public_url: server.public_url.clone(),
            signup_policy: server.signup_policy,
            cors_allowed_origins: server.cors_allowed_origins.clone(),
            cookie_secure,
            ..Self::default()
        }
    }

    /// Loads [`AuthConfig`] from process environment variables layered on top of `server`.
    pub fn from_env(server: &ServerConfig) -> Result<Self, AuthError> {
        Self::from_lookup(server, |key| std::env::var(key).ok())
    }

    /// Loads [`AuthConfig`] using a custom lookup closure (supports `OPENDING_ALLOW_SIGNUP=false|invite|open`).
    pub fn from_lookup<F>(server: &ServerConfig, lookup: F) -> Result<Self, AuthError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut cfg = Self::from_server_config(server);

        if let Some(raw_signup) = lookup("OPENDING_ALLOW_SIGNUP").filter(|v| !v.trim().is_empty()) {
            cfg.signup_policy = parse_allow_signup(&raw_signup)?;
        }

        if let Some(raw_invites) = lookup("OPENDING_INVITE_TOKENS") {
            cfg.invite_tokens = raw_invites
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }

        if let Some(raw_ttl) = lookup("OPENDING_SESSION_TTL_SECS").filter(|v| !v.trim().is_empty())
        {
            let parsed = raw_ttl.trim().parse::<u64>().map_err(|err| {
                AuthError::bad_request(
                    "invalid_config",
                    format!("invalid OPENDING_SESSION_TTL_SECS: {err}"),
                )
            })?;
            cfg.session_ttl_secs = parsed.max(60);
        }

        if let Some(raw_trust) =
            lookup("OPENDING_TRUST_PROXY_HEADERS").filter(|v| !v.trim().is_empty())
        {
            cfg.trust_proxy_headers = matches!(
                raw_trust.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            );
        }

        if let Some(issuer) = lookup("OPENDING_OIDC_ISSUER_URL").filter(|v| !v.trim().is_empty()) {
            let client_id = lookup("OPENDING_OIDC_CLIENT_ID")
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| {
                    AuthError::bad_request(
                        "invalid_oidc_config",
                        "OPENDING_OIDC_CLIENT_ID is required when OPENDING_OIDC_ISSUER_URL is set",
                    )
                })?;
            let slug = lookup("OPENDING_OIDC_PROVIDER")
                .map(|v| v.trim().to_ascii_lowercase())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "oidc".to_string());
            let display_name = lookup("OPENDING_OIDC_DISPLAY_NAME")
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| "SSO".to_string());
            let redirect_uri = lookup("OPENDING_OIDC_REDIRECT_URI")
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| {
                    format!(
                        "{}/api/v1/auth/oidc/callback",
                        cfg.public_url.trim_end_matches('/')
                    )
                });
            let scopes = lookup("OPENDING_OIDC_SCOPES")
                .filter(|v| !v.trim().is_empty())
                .map(|raw| {
                    raw.split(|c: char| c.is_ascii_whitespace() || c == ',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .collect()
                })
                .unwrap_or_else(|| {
                    vec![
                        "openid".to_string(),
                        "email".to_string(),
                        "profile".to_string(),
                    ]
                });
            cfg.oidc = Some(OidcProviderConfig {
                slug,
                display_name,
                issuer_url: issuer.trim().trim_end_matches('/').to_string(),
                client_id,
                client_secret: lookup("OPENDING_OIDC_CLIENT_SECRET")
                    .filter(|v| !v.trim().is_empty()),
                redirect_uri,
                scopes,
            });
        }

        Ok(cfg)
    }

    /// Returns the deduplicated list of normalized origins permitted for CSRF and WebAuthn checks.
    #[must_use]
    pub fn allowed_origins(&self) -> Vec<String> {
        let mut origins = Vec::new();
        if let Some(origin) = normalize_origin(&self.public_url) {
            origins.push(origin);
        }
        for raw in &self.cors_allowed_origins {
            if let Some(origin) = normalize_origin(raw)
                && !origins.contains(&origin)
            {
                origins.push(origin);
            }
        }
        origins
    }
}

/// Parses `OPENDING_ALLOW_SIGNUP` (`false` | `invite` | `open` | `true` | `closed`).
pub fn parse_allow_signup(raw: &str) -> Result<SignupPolicy, AuthError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "open" | "true" | "1" => Ok(SignupPolicy::Open),
        "invite" | "invite_only" | "invite-only" => Ok(SignupPolicy::InviteOnly),
        "false" | "0" | "closed" | "disabled" => Ok(SignupPolicy::Closed),
        other => Err(AuthError::bad_request(
            "invalid_signup_policy",
            format!(
                "invalid OPENDING_ALLOW_SIGNUP value '{other}'; expected false, invite, or open"
            ),
        )),
    }
}

/// Bounded in-memory throttle preventing excessive `last_used_at` writes on busy tokens/sessions.
#[derive(Debug, Clone)]
struct LastUsedThrottle {
    interval: Duration,
    max_keys: usize,
    seen: Arc<Mutex<HashMap<Uuid, Instant>>>,
}

impl LastUsedThrottle {
    fn new(interval: Duration, max_keys: usize) -> Self {
        Self {
            interval,
            max_keys: max_keys.max(1),
            seen: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn should_touch(&self, id: Uuid) -> bool {
        let now = Instant::now();
        let mut guard = self
            .seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(&prev) = guard.get(&id)
            && now.saturating_duration_since(prev) < self.interval
        {
            return false;
        }
        if !guard.contains_key(&id) && guard.len() >= self.max_keys {
            guard.retain(|_, ts| now.saturating_duration_since(*ts) < self.interval);
            if guard.len() >= self.max_keys
                && let Some(oldest) = guard.iter().min_by_key(|(_, ts)| **ts).map(|(k, _)| *k)
            {
                guard.remove(&oldest);
            }
        }
        guard.insert(id, now);
        true
    }
}

/// Shared runtime state for authentication extractors and routes.
#[derive(Debug, Clone)]
pub struct AuthState {
    /// Unified SQLite/PostgreSQL storage repository.
    pub repo: Arc<dyn Repository>,
    /// Authentication runtime configuration.
    pub config: AuthConfig,
    /// Per-IP and per-account sliding-window login rate limiter.
    pub rate_limiter: LoginRateLimiter,
    /// Bounded ephemeral WebAuthn challenge store.
    pub passkey_challenges: PasskeyChallengeStore,
    /// Optional OIDC SSO service.
    pub oidc: Option<OidcService>,
    /// Optional durable store of CLI-created signup invites (`opending-server admin invite create`).
    pub signup_invites: Option<AdminInviteStore>,
    /// Serializes first-user bootstrap checks.
    pub(crate) bootstrap_lock: Arc<AsyncMutex<()>>,
    /// Serializes per-user MFA / passkey record updates.
    pub(crate) mfa_lock: Arc<AsyncMutex<()>>,
    last_used_throttle: LastUsedThrottle,
}

impl AuthState {
    /// Constructs a new [`AuthState`] from a repository handle and [`AuthConfig`].
    pub fn new(repo: Arc<dyn Repository>, config: AuthConfig) -> Result<Self, AuthError> {
        let oidc = match &config.oidc {
            Some(oidc_cfg) => Some(OidcService::new(oidc_cfg.clone())?),
            None => None,
        };
        let rate_limiter = LoginRateLimiter::new(config.rate_limit);
        let last_used_throttle = LastUsedThrottle::new(
            Duration::from_secs(config.last_used_throttle_secs),
            MAX_LAST_USED_TRACKED_KEYS,
        );
        Ok(Self {
            repo,
            config,
            rate_limiter,
            passkey_challenges: PasskeyChallengeStore::default(),
            oidc,
            signup_invites: None,
            bootstrap_lock: Arc::new(AsyncMutex::new(())),
            mfa_lock: Arc::new(AsyncMutex::new(())),
            last_used_throttle,
        })
    }

    /// Attaches a durable [`AdminInviteStore`] for verifying CLI-created signup invites.
    #[must_use]
    pub fn with_signup_invites(mut self, store: AdminInviteStore) -> Self {
        self.signup_invites = Some(store);
        self
    }

    /// Returns the normalized allowed origins for CSRF and WebAuthn validation.
    #[must_use]
    pub fn allowed_origins(&self) -> Vec<String> {
        self.config.allowed_origins()
    }

    /// Revokes `previous_session_id` (if provided) and issues a freshly rotated [`UserSession`].
    ///
    /// Returns `(plaintext_session_token, persisted_session)`.
    pub async fn rotate_session(
        &self,
        user_id: UserId,
        previous_session_id: Option<Uuid>,
        user_agent: Option<String>,
        ip_address: Option<String>,
    ) -> Result<(String, UserSession), AuthError> {
        let now = now_timestamp();
        if let Some(prev_id) = previous_session_id {
            let _ = self.repo.revoke_session(prev_id, now).await?;
        }
        let generated = generate_session_token();
        let ttl_ms = i64::try_from(self.config.session_ttl_secs)
            .unwrap_or(i64::MAX / 1000)
            .saturating_mul(1000);
        let session = UserSession {
            id: Uuid::now_v7(),
            user_id,
            token_hash: generated.hash,
            user_agent,
            ip_address,
            expires_at: Timestamp::from_millis(now.as_millis().saturating_add(ttl_ms)),
            revoked_at: None,
            last_used_at: now,
            created_at: now,
        };
        self.repo.create_session(&session).await?;
        Ok((generated.plaintext, session))
    }

    /// Schedules a throttled asynchronous `last_used_at` update for a PAT.
    pub(crate) fn schedule_touch_pat(&self, pat_id: Uuid, used_at: Timestamp) {
        if !self.last_used_throttle.should_touch(pat_id) {
            return;
        }
        let repo = Arc::clone(&self.repo);
        tokio::spawn(async move {
            let _ = repo.touch_pat(pat_id, used_at).await;
        });
    }

    /// Schedules a throttled asynchronous `last_used_at` update for a session.
    pub(crate) fn schedule_touch_session(&self, session_id: Uuid, used_at: Timestamp) {
        if !self.last_used_throttle.should_touch(session_id) {
            return;
        }
        let repo = Arc::clone(&self.repo);
        tokio::spawn(async move {
            let _ = repo.touch_session(session_id, used_at).await;
        });
    }
}
