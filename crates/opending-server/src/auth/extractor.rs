//! Axum [`AuthContext`] extractor, scope guards, session cookie parsing, and CSRF enforcement.

use std::net::{IpAddr, SocketAddr};

use axum::extract::{ConnectInfo, FromRef, FromRequestParts, Request, State};
use axum::http::header::{AUTHORIZATION, COOKIE, ORIGIN, REFERER};
use axum::http::{HeaderMap, HeaderValue, Method, request::Parts};
use axum::middleware::Next;
use axum::response::Response;
use opending_core::{ActorType, UserId};
use uuid::Uuid;

use crate::auth::AuthState;
use crate::auth::crypto::{constant_time_str_eq, is_valid_pat_format, now_timestamp, sha256_hex};
use crate::auth::error::AuthError;
use crate::auth::passkey::normalize_origin;
use crate::auth::scopes::{Scope, ScopeSet};
use crate::db::UserRole;

/// Name of the HttpOnly session cookie (matches `contracts/openapi.yaml`).
pub const SESSION_COOKIE_NAME: &str = "opending_session";

/// Request extension holding a verified peer IP address (alternative to `ConnectInfo<SocketAddr>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp(pub IpAddr);

/// Optional peer IP extracted from [`ClientIp`] or Axum's [`ConnectInfo<SocketAddr>`] extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionalPeerIp(pub Option<IpAddr>);

impl<S> FromRequestParts<S> for OptionalPeerIp
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let ip = parts.extensions.get::<ClientIp>().map(|c| c.0).or_else(|| {
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|ci| ci.0.ip())
        });
        Ok(Self(ip))
    }
}

/// Resolved identity, authentication mechanism, and scope capabilities for an HTTP request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    /// Authenticated OpenDing user ID.
    pub user_id: UserId,
    /// Active session ID when authenticated via cookie session.
    pub session_id: Option<Uuid>,
    /// Active PAT ID when authenticated via `Authorization: Bearer od_pat_...`.
    pub token_id: Option<Uuid>,
    /// Actor classification (`Human`, `Agent`, or `Integration`).
    pub actor_type: ActorType,
    /// Granted permission scopes.
    pub scopes: ScopeSet,
    /// Enforces Trash-only safety guards (`true` for `mcp` / `agent` tokens).
    pub forbid_hard_delete: bool,
    /// `true` when authenticated via browser session cookie (subject to CSRF validation).
    pub via_cookie: bool,
}

impl AuthContext {
    /// Verifies that the caller possesses `scope`, returning `403 Forbidden` otherwise.
    pub fn require_scope(&self, scope: Scope) -> Result<(), AuthError> {
        if self.scopes.allows(scope) {
            Ok(())
        } else {
            Err(AuthError::forbidden(
                "insufficient_scope",
                format!("missing required scope '{}'", scope.as_str()),
            ))
        }
    }

    /// Verifies that the caller possesses at least one scope in `scopes`.
    pub fn require_any_scope(&self, scopes: &[Scope]) -> Result<(), AuthError> {
        if scopes.iter().any(|s| self.scopes.allows(*s)) {
            Ok(())
        } else {
            let names: Vec<&str> = scopes.iter().map(Scope::as_str).collect();
            Err(AuthError::forbidden(
                "insufficient_scope",
                format!("requires one of scopes: {}", names.join(", ")),
            ))
        }
    }

    /// Rejects permanent/hard delete operations when `forbid_hard_delete` is enforced.
    pub fn require_hard_delete(&self) -> Result<(), AuthError> {
        if self.forbid_hard_delete {
            Err(AuthError::forbidden(
                "hard_delete_forbidden",
                "agent/mcp tokens are forbidden from performing permanent hard deletes",
            ))
        } else {
            Ok(())
        }
    }

    /// Verifies that the caller has administrative privileges.
    pub fn require_admin(&self) -> Result<(), AuthError> {
        self.require_scope(Scope::Admin)
    }

    /// Returns `true` when authenticated via an interactive session cookie.
    #[must_use]
    pub const fn is_session(&self) -> bool {
        self.via_cookie && self.session_id.is_some()
    }

    /// Returns `true` when authenticated via a scoped Personal Access Token.
    #[must_use]
    pub const fn is_pat(&self) -> bool {
        !self.via_cookie && self.token_id.is_some()
    }
}

/// Reusable scope guard descriptor for handler-level or middleware-level checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequireScope(pub Scope);

impl RequireScope {
    /// Creates a new scope guard requiring `scope`.
    #[must_use]
    pub const fn new(scope: Scope) -> Self {
        Self(scope)
    }

    /// Checks `auth` against the required scope, returning `403 Forbidden` on mismatch.
    pub fn check(&self, auth: &AuthContext) -> Result<(), AuthError> {
        auth.require_scope(self.0)
    }
}

/// Composite state wrapper enabling [`require_scope_middleware`] with Axum `from_fn_with_state`.
#[derive(Debug, Clone)]
pub struct ScopeGuardState {
    /// Shared authentication state.
    pub auth: AuthState,
    /// Scope required by the guarded route(s).
    pub required: RequireScope,
}

impl ScopeGuardState {
    /// Constructs a new [`ScopeGuardState`] for `required` scope enforcement.
    #[must_use]
    pub fn new(auth: AuthState, required: Scope) -> Self {
        Self {
            auth,
            required: RequireScope(required),
        }
    }
}

impl FromRef<ScopeGuardState> for AuthState {
    fn from_ref(input: &ScopeGuardState) -> Self {
        input.auth.clone()
    }
}

/// Axum middleware that enforces [`RequireScope`] on any protected route.
pub async fn require_scope_middleware(
    State(guard): State<ScopeGuardState>,
    auth: AuthContext,
    req: Request,
    next: Next,
) -> Result<Response, AuthError> {
    guard.required.check(&auth)?;
    Ok(next.run(req).await)
}

impl<S> FromRequestParts<S> for AuthContext
where
    AuthState: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = AuthError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let auth_state = AuthState::from_ref(state);
        resolve_auth_context(&auth_state, &parts.method, &parts.headers).await
    }
}

/// Resolves an [`AuthContext`] from `Authorization: Bearer od_pat_...` or the `opending_session` cookie.
pub async fn resolve_auth_context(
    state: &AuthState,
    method: &Method,
    headers: &HeaderMap,
) -> Result<AuthContext, AuthError> {
    if let Some(auth_header) = headers.get(AUTHORIZATION) {
        let header_str = auth_header.to_str().map_err(|_| {
            AuthError::unauthorized(
                "invalid_authorization_header",
                "malformed Authorization header",
            )
        })?;
        return authenticate_bearer_pat(state, header_str).await;
    }

    if let Some(cookie_token) = extract_cookie_value(headers, SESSION_COOKIE_NAME) {
        let ctx = authenticate_session_cookie(state, &cookie_token).await?;
        if is_mutating_method(method) {
            validate_csrf_origin(state, headers)?;
        }
        return Ok(ctx);
    }

    Err(AuthError::unauthorized(
        "authentication_required",
        "missing authentication credentials",
    ))
}

async fn authenticate_bearer_pat(
    state: &AuthState,
    header_str: &str,
) -> Result<AuthContext, AuthError> {
    let trimmed = header_str.trim();
    let Some((scheme, token)) = trimmed.split_once(' ') else {
        return Err(AuthError::unauthorized(
            "invalid_bearer_token",
            "expected 'Authorization: Bearer <token>'",
        ));
    };
    if !scheme.eq_ignore_ascii_case("bearer") {
        return Err(AuthError::unauthorized(
            "unsupported_auth_scheme",
            "unsupported Authorization scheme",
        ));
    }
    let token = token.trim();
    if !is_valid_pat_format(token) {
        return Err(AuthError::unauthorized(
            "invalid_pat",
            "invalid personal access token format",
        ));
    }

    let token_hash = sha256_hex(token.as_bytes());
    let Some(pat) = state.repo.get_pat_by_token_hash(&token_hash).await? else {
        return Err(AuthError::unauthorized(
            "invalid_pat",
            "invalid or unknown personal access token",
        ));
    };

    if !constant_time_str_eq(&pat.token_hash, &token_hash) {
        return Err(AuthError::unauthorized(
            "invalid_pat",
            "invalid personal access token",
        ));
    }

    if pat.revoked_at.is_some() {
        return Err(AuthError::unauthorized(
            "pat_revoked",
            "personal access token has been revoked",
        ));
    }

    let now = now_timestamp();
    if let Some(expires_at) = pat.expires_at
        && expires_at <= now
    {
        return Err(AuthError::unauthorized(
            "pat_expired",
            "personal access token has expired",
        ));
    }

    let Some(user) = state.repo.get_user_by_id(pat.user_id).await? else {
        return Err(AuthError::unauthorized(
            "user_not_found",
            "token owner no longer exists",
        ));
    };
    if user.disabled_at.is_some() {
        return Err(AuthError::unauthorized(
            "account_disabled",
            "account has been disabled",
        ));
    }

    let scopes = ScopeSet::parse_strings(&pat.scopes).map_err(|_| {
        AuthError::unauthorized("invalid_pat_scopes", "stored token scopes are invalid")
    })?;
    if scopes.contains(Scope::Admin) && user.role != UserRole::Admin {
        return Err(AuthError::forbidden(
            "admin_role_required",
            "admin scope requires an active admin account",
        ));
    }

    let actor_type = scopes.infer_pat_actor_type();
    let forbid_hard_delete = scopes.forbids_hard_delete(actor_type);

    state.schedule_touch_pat(pat.id, now);

    Ok(AuthContext {
        user_id: user.id,
        session_id: None,
        token_id: Some(pat.id),
        actor_type,
        scopes,
        forbid_hard_delete,
        via_cookie: false,
    })
}

async fn authenticate_session_cookie(
    state: &AuthState,
    cookie_token: &str,
) -> Result<AuthContext, AuthError> {
    if cookie_token.is_empty() {
        return Err(AuthError::unauthorized(
            "invalid_session",
            "empty session cookie",
        ));
    }

    let token_hash = sha256_hex(cookie_token.as_bytes());
    let Some(session) = state.repo.get_session_by_token_hash(&token_hash).await? else {
        return Err(AuthError::unauthorized(
            "invalid_session",
            "invalid or unknown session",
        ));
    };

    if !constant_time_str_eq(&session.token_hash, &token_hash) {
        return Err(AuthError::unauthorized(
            "invalid_session",
            "invalid session token",
        ));
    }

    if session.revoked_at.is_some() {
        return Err(AuthError::unauthorized(
            "session_revoked",
            "session has been revoked",
        ));
    }

    let now = now_timestamp();
    if session.expires_at <= now {
        return Err(AuthError::unauthorized(
            "session_expired",
            "session has expired",
        ));
    }

    let Some(user) = state.repo.get_user_by_id(session.user_id).await? else {
        return Err(AuthError::unauthorized(
            "user_not_found",
            "session owner no longer exists",
        ));
    };
    if user.disabled_at.is_some() {
        return Err(AuthError::unauthorized(
            "account_disabled",
            "account has been disabled",
        ));
    }

    let scopes = ScopeSet::full_session(user.role == UserRole::Admin);
    state.schedule_touch_session(session.id, now);

    Ok(AuthContext {
        user_id: user.id,
        session_id: Some(session.id),
        token_id: None,
        actor_type: ActorType::Human,
        scopes,
        forbid_hard_delete: false,
        via_cookie: true,
    })
}

/// Validates `Origin` or `Referer` against configured allowed origins for cookie-authenticated mutations.
pub fn validate_csrf_origin(state: &AuthState, headers: &HeaderMap) -> Result<(), AuthError> {
    let allowed = state.allowed_origins();

    let candidate_raw = headers
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get(REFERER)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

    let Some(raw_origin) = candidate_raw else {
        return Err(AuthError::forbidden(
            "csrf_origin_missing",
            "cookie-authenticated mutating requests require a valid Origin or Referer header",
        ));
    };

    let Some(normalized) = normalize_origin(raw_origin) else {
        return Err(AuthError::forbidden(
            "csrf_origin_invalid",
            "invalid Origin or Referer header",
        ));
    };

    if allowed
        .iter()
        .any(|allowed_origin| allowed_origin == &normalized)
    {
        Ok(())
    } else {
        Err(AuthError::forbidden(
            "csrf_origin_mismatch",
            "cross-origin cookie-authenticated request rejected by CSRF protection",
        ))
    }
}

/// Returns `true` for HTTP methods that mutate server state and require CSRF validation under cookie auth.
#[must_use]
pub fn is_mutating_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

/// Extracts a named cookie value from all `Cookie` request headers.
#[must_use]
pub fn extract_cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    for header_val in headers.get_all(COOKIE) {
        let Ok(raw) = header_val.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let trimmed = pair.trim();
            if let Some((k, v)) = trimmed.split_once('=')
                && k.trim() == name
            {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// Builds the `Set-Cookie` header value for an `HttpOnly`, `SameSite=Lax` session cookie.
pub fn build_session_cookie_header(
    token: &str,
    max_age_secs: u64,
    secure: bool,
) -> Result<HeaderValue, AuthError> {
    let mut cookie = format!(
        "{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}"
    );
    if secure {
        cookie.push_str("; Secure");
    }
    HeaderValue::from_str(&cookie)
        .map_err(|err| AuthError::Internal(format!("invalid session cookie header: {err}")))
}

/// Builds a `Set-Cookie` header that immediately expires the session cookie.
pub fn build_clear_session_cookie_header(secure: bool) -> Result<HeaderValue, AuthError> {
    let mut cookie = format!("{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    if secure {
        cookie.push_str("; Secure");
    }
    HeaderValue::from_str(&cookie)
        .map_err(|err| AuthError::Internal(format!("invalid clear-cookie header: {err}")))
}
