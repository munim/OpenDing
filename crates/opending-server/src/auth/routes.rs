//! Axum 0.8 HTTP routes for local auth, TOTP, WebAuthn passkeys, OIDC PKCE SSO, and PATs.

use std::fmt;
use std::net::IpAddr;

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::header::{LOCATION, SET_COOKIE, USER_AGENT};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use opending_core::{ActorType, Timestamp, UserId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::AuthState;
use crate::auth::crypto::{
    constant_time_str_eq, generate_pat, hash_password_with_config, now_timestamp, now_unix_secs,
    sha256_hex, validate_password_policy, verify_password,
};
use crate::auth::error::AuthError;
use crate::auth::extractor::{
    AuthContext, OptionalPeerIp, SESSION_COOKIE_NAME, build_clear_session_cookie_header,
    build_session_cookie_header, extract_cookie_value,
};
use crate::auth::mfa::{
    TotpAlgorithm, create_totp_enrollment, load_totp_record, save_totp_record,
    verify_totp_or_recovery,
};
use crate::auth::oidc::VerifiedOidcClaims;
use crate::auth::passkey::{
    PasskeyChallengeKind, PasskeyRecord, get_passkey_by_credential_id, list_user_passkeys,
    parse_attestation_object, replace_passkey, rp_id_from_public_url, save_passkey,
    verify_assertion, verify_client_data,
};
use crate::auth::scopes::{Scope, ScopeSet};
use crate::config::SignupPolicy;
use crate::db::{OidcIdentity, PersonalAccessToken, User, UserRole};

/// Builds a standalone Axum [`Router`] mounting all `/api/v1/auth/*` and `/api/v1/tokens*` endpoints.
pub fn router(state: AuthState) -> Router {
    auth_router().merge(tokens_router()).with_state(state)
}

/// Builds the `/api/v1/auth/*` sub-router parameterized by [`AuthState`].
pub fn auth_router() -> Router<AuthState> {
    Router::new()
        .route("/api/v1/auth/providers", get(get_providers))
        .route("/api/v1/auth/register", post(register_local))
        .route("/api/v1/auth/login", post(login_local))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/me", get(get_me))
        .route("/api/v1/auth/totp/setup", post(totp_setup))
        .route("/api/v1/auth/totp/verify", post(totp_verify))
        .route(
            "/api/v1/auth/passkeys/register/start",
            post(passkey_register_start),
        )
        .route(
            "/api/v1/auth/passkeys/register/finish",
            post(passkey_register_finish),
        )
        .route(
            "/api/v1/auth/passkeys/login/start",
            post(passkey_login_start),
        )
        .route(
            "/api/v1/auth/passkeys/login/finish",
            post(passkey_login_finish),
        )
        .route("/api/v1/auth/oidc/login", get(oidc_login))
        .route("/api/v1/auth/oidc/callback", get(oidc_callback))
}

/// Builds the `/api/v1/tokens` and `/api/v1/tokens/{id}` sub-router parameterized by [`AuthState`].
pub fn tokens_router() -> Router<AuthState> {
    Router::new()
        .route("/api/v1/tokens", get(list_tokens).post(create_token))
        .route("/api/v1/tokens/{id}", delete(revoke_token))
}

// ============================================================================
// Request / Response DTOs
// ============================================================================

/// Enabled authentication providers returned by `GET /api/v1/auth/providers`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthProvidersResponse {
    /// Local Argon2id credential authentication status.
    pub local: LocalProviderInfo,
    /// Configured account registration policy.
    pub signup_policy: SignupPolicy,
    /// `true` when zero users exist and first-user admin bootstrap is open.
    pub bootstrap_required: bool,
    /// Optional OIDC SSO provider configuration status.
    pub oidc: OidcProviderInfo,
}

/// Local password authentication metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalProviderInfo {
    /// Whether local email/password auth is enabled.
    pub enabled: bool,
}

/// OIDC SSO provider public metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OidcProviderInfo {
    /// Whether OIDC SSO is configured and enabled.
    pub enabled: bool,
    /// Provider slug when enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Human-readable provider display name when enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

/// Local registration payload (`password` redacted in `Debug`).
#[derive(Clone, Deserialize)]
pub struct RegisterRequest {
    /// User email address.
    pub email: String,
    /// Plaintext password (never logged or persisted).
    pub password: String,
    /// Optional unique username (derived from email if omitted).
    #[serde(default)]
    pub username: Option<String>,
    /// Optional display name (derived from username/email if omitted).
    #[serde(default)]
    pub display_name: Option<String>,
    /// Optional signup invite token (required under `SignupPolicy::InviteOnly`).
    #[serde(default)]
    pub invite_token: Option<String>,
}

impl fmt::Debug for RegisterRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisterRequest")
            .field("email", &self.email)
            .field("password", &"[REDACTED]")
            .field("username", &self.username)
            .field("display_name", &self.display_name)
            .field(
                "invite_token",
                &self.invite_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Local login payload (`password` redacted in `Debug`).
#[derive(Clone, Deserialize)]
pub struct LoginRequest {
    /// Email address (or username).
    pub email: String,
    /// Plaintext password (never logged or persisted).
    pub password: String,
    /// Optional 6-digit TOTP code when MFA is enabled.
    #[serde(default)]
    pub totp_code: Option<String>,
    /// Optional single-use MFA recovery code when MFA is enabled.
    #[serde(default)]
    pub recovery_code: Option<String>,
}

impl fmt::Debug for LoginRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginRequest")
            .field("email", &self.email)
            .field("password", &"[REDACTED]")
            .field("totp_code", &self.totp_code.as_ref().map(|_| "[REDACTED]"))
            .field(
                "recovery_code",
                &self.recovery_code.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Authenticated user profile response (aligned with `UserProfile` in `contracts/openapi.yaml`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserProfileResponse {
    /// User ID.
    pub id: UserId,
    /// Normalized email address.
    pub email: String,
    /// Unique username.
    pub username: String,
    /// Display name.
    pub display_name: String,
    /// Server-wide role (`admin` or `member`).
    pub role: UserRole,
    /// Granted scopes for the current session or PAT.
    pub scopes: Vec<String>,
    /// Actor classification (`human`, `agent`, `integration`).
    pub actor_type: ActorType,
    /// Whether permanent/hard deletes are forbidden for the current token.
    pub forbid_hard_delete: bool,
    /// Whether TOTP MFA is enabled on this account.
    pub totp_enabled: bool,
    /// Number of registered WebAuthn passkeys.
    pub passkey_count: usize,
}

/// Session establishment response (aligned with `AuthSessionResponse` in `contracts/openapi.yaml`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthSessionResponse {
    /// Authenticated user profile.
    pub user: UserProfileResponse,
    /// Session expiration instant (UTC epoch ms).
    pub expires_at_ms: Timestamp,
}

/// TOTP setup response (secret and recovery codes returned ONCE).
#[derive(Clone, Serialize, Deserialize)]
pub struct TotpSetupResponse {
    /// Base32-encoded TOTP secret.
    pub secret: String,
    /// `otpauth://totp/...` provisioning URI.
    pub otpauth_uri: String,
    /// Single-use plaintext recovery codes (returned ONCE).
    pub recovery_codes: Vec<String>,
}

impl fmt::Debug for TotpSetupResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TotpSetupResponse")
            .field("secret", &"[REDACTED]")
            .field("otpauth_uri", &"[REDACTED]")
            .field("recovery_codes_count", &self.recovery_codes.len())
            .finish()
    }
}

/// TOTP verification payload.
#[derive(Clone, Deserialize)]
pub struct TotpVerifyRequest {
    /// 6-digit TOTP code or single-use recovery code.
    pub code: String,
}

impl fmt::Debug for TotpVerifyRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TotpVerifyRequest")
            .field("code", &"[REDACTED]")
            .finish()
    }
}

/// TOTP verification response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TotpVerifyResponse {
    /// Whether verification succeeded.
    pub verified: bool,
    /// Whether TOTP is now enabled on the account.
    pub enabled: bool,
    /// Number of remaining unused recovery codes.
    pub remaining_recovery_codes: usize,
    /// Rotated session expiration instant (UTC epoch ms), when authenticated via session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<Timestamp>,
}

/// WebAuthn passkey registration start options.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasskeyRegisterStartResponse {
    /// Server correlation ID for this challenge.
    pub challenge_id: String,
    /// Base64url random WebAuthn challenge.
    pub challenge: String,
    /// Relying Party descriptor.
    pub rp: PasskeyRpInfo,
    /// User descriptor.
    pub user: PasskeyUserInfo,
    /// Supported public key credential algorithms (`ES256`, `RS256`).
    pub pub_key_cred_params: Vec<PasskeyCredParam>,
    /// Existing credential IDs to exclude from re-registration.
    pub exclude_credentials: Vec<String>,
}

/// WebAuthn Relying Party descriptor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasskeyRpInfo {
    /// Relying Party ID (effective domain).
    pub id: String,
    /// Human-readable Relying Party name.
    pub name: String,
}

/// WebAuthn user handle descriptor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasskeyUserInfo {
    /// User UUID string.
    pub id: String,
    /// Account email/username.
    pub name: String,
    /// Account display name.
    pub display_name: String,
}

/// WebAuthn `PublicKeyCredentialParameters` entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasskeyCredParam {
    /// Always `"public-key"`.
    #[serde(rename = "type")]
    pub cred_type: String,
    /// COSE algorithm identifier (`-7` for ES256, `-257` for RS256).
    pub alg: i64,
}

/// WebAuthn passkey registration finish request.
#[derive(Debug, Clone, Deserialize)]
pub struct PasskeyRegisterFinishRequest {
    /// Challenge correlation ID from `/passkeys/register/start`.
    pub challenge_id: String,
    /// Optional human-readable label for this passkey.
    #[serde(default)]
    pub label: Option<String>,
    /// Base64url-encoded `clientDataJSON`.
    pub client_data_json: String,
    /// Base64url-encoded CBOR `attestationObject`.
    pub attestation_object: String,
}

/// WebAuthn passkey registration finish response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasskeyRegisterFinishResponse {
    /// Base64url credential ID.
    pub credential_id: String,
    /// Passkey display label.
    pub label: String,
    /// Initial signature counter.
    pub sign_count: u32,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Rotated session expiration instant, if authenticated via session cookie.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<Timestamp>,
}

/// Optional WebAuthn login start payload.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PasskeyLoginStartRequest {
    /// Optional email hint to scope `allow_credentials`.
    #[serde(default)]
    pub email: Option<String>,
}

/// WebAuthn passkey assertion start options.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasskeyLoginStartResponse {
    /// Server correlation ID for this challenge.
    pub challenge_id: String,
    /// Base64url random WebAuthn challenge.
    pub challenge: String,
    /// Relying Party ID.
    pub rp_id: String,
    /// Allowed credential IDs (empty for discoverable credentials).
    pub allow_credentials: Vec<String>,
}

/// WebAuthn passkey assertion finish request.
#[derive(Debug, Clone, Deserialize)]
pub struct PasskeyLoginFinishRequest {
    /// Challenge correlation ID from `/passkeys/login/start`.
    pub challenge_id: String,
    /// Base64url credential ID asserted by the authenticator.
    pub credential_id: String,
    /// Base64url-encoded `clientDataJSON`.
    pub client_data_json: String,
    /// Base64url-encoded `authenticatorData`.
    pub authenticator_data: String,
    /// Base64url-encoded assertion signature.
    pub signature: String,
}

/// Query parameters for `GET /api/v1/auth/oidc/login`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct OidcLoginQuery {
    /// Set to `"json"` to receive the redirect URL as JSON instead of a `302` redirect.
    #[serde(default)]
    pub format: Option<String>,
}

/// JSON response for `GET /api/v1/auth/oidc/login?format=json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OidcLoginJsonResponse {
    /// Provider authorization URL with PKCE S256 challenge, state, and nonce.
    pub authorization_url: String,
    /// Ephemeral CSRF state token.
    pub state: String,
}

/// Query parameters for `GET /api/v1/auth/oidc/callback`.
#[derive(Debug, Clone, Deserialize)]
pub struct OidcCallbackQuery {
    /// Authorization code from OIDC provider.
    pub code: String,
    /// Ephemeral CSRF state token.
    pub state: String,
}

/// Personal Access Token summary (never contains plaintext secret or token hash).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonalTokenSummary {
    /// Unique PAT identifier.
    pub id: Uuid,
    /// Human-readable label.
    pub name: String,
    /// Safe non-secret display prefix (`od_pat_...`).
    pub token_prefix: String,
    /// Granted scope strings.
    pub scopes: Vec<String>,
    /// Optional expiration instant (UTC epoch ms).
    pub expires_at: Option<Timestamp>,
    /// Optional last usage instant (UTC epoch ms).
    pub last_used_at: Option<Timestamp>,
    /// Creation instant (UTC epoch ms).
    pub created_at: Timestamp,
}

/// PAT list response matching `contracts/openapi.yaml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListTokensResponse {
    /// Active (non-revoked) PAT metadata records.
    pub items: Vec<PersonalTokenSummary>,
}

/// PAT creation request matching `contracts/openapi.yaml`.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateTokenRequest {
    /// Human-readable token label.
    pub name: String,
    /// Requested permission scopes.
    pub scopes: Vec<String>,
    /// Optional expiration instant (UTC epoch ms).
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
}

/// PAT creation response returning the plaintext token ONCE.
#[derive(Clone, Serialize, Deserialize)]
pub struct CreatedTokenResponse {
    /// Plaintext PAT (`od_pat_...`) returned once on creation.
    pub token: String,
    /// Persisted PAT metadata summary.
    pub summary: PersonalTokenSummary,
}

impl fmt::Debug for CreatedTokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedTokenResponse")
            .field("token", &"[REDACTED]")
            .field("summary", &self.summary)
            .finish()
    }
}

// ============================================================================
// Handlers: Providers, Local Registration, Login, Logout, Me
// ============================================================================

async fn get_providers(
    State(state): State<AuthState>,
) -> Result<Json<AuthProvidersResponse>, AuthError> {
    let bootstrap_required = state.repo.list_users().await?.is_empty();
    let oidc = match &state.oidc {
        Some(service) => OidcProviderInfo {
            enabled: true,
            provider: Some(service.config().slug.clone()),
            display_name: Some(service.config().display_name.clone()),
        },
        None => OidcProviderInfo {
            enabled: false,
            provider: None,
            display_name: None,
        },
    };

    Ok(Json(AuthProvidersResponse {
        local: LocalProviderInfo { enabled: true },
        signup_policy: state.config.signup_policy,
        bootstrap_required,
        oidc,
    }))
}

async fn register_local(
    State(state): State<AuthState>,
    OptionalPeerIp(peer_ip): OptionalPeerIp,
    headers: HeaderMap,
    Json(req): Json<RegisterRequest>,
) -> Result<Response, AuthError> {
    let email = normalize_and_validate_email(&req.email)?;
    validate_password_policy(&req.password)?;

    let username = match req
        .username
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => sanitize_username(raw)?,
        None => derive_unique_username(&state, &email).await?,
    };
    let display_name = req
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| username.clone());

    let argon2_cfg = state.config.argon2;
    let password_owned = req.password;
    let password_hash =
        tokio::task::spawn_blocking(move || hash_password_with_config(&password_owned, argon2_cfg))
            .await
            .map_err(|err| AuthError::Internal(format!("password hash task panicked: {err}")))??;

    // Serialize bootstrap + signup policy check so concurrent initial signups cannot race.
    let _bootstrap_guard = state.bootstrap_lock.lock().await;
    let existing_users = state.repo.list_users().await?;
    let is_first_user = existing_users.is_empty();

    if existing_users.iter().any(|u| u.email == email) {
        return Err(AuthError::conflict(
            "email_taken",
            "an account with this email already exists",
        ));
    }

    let role = if is_first_user {
        UserRole::Admin
    } else {
        enforce_signup_policy(&state, req.invite_token.as_deref()).await?;
        UserRole::Member
    };

    let now = now_timestamp();
    let user = User {
        id: UserId::new(),
        email,
        username,
        display_name,
        password_hash: Some(password_hash),
        role,
        disabled_at: None,
        created_at: now,
        updated_at: now,
    };
    state.repo.create_user(&user).await?;
    drop(_bootstrap_guard);

    let (token, session) = issue_rotated_session(&state, &user, &headers, peer_ip, None).await?;
    let profile = build_user_profile(
        &state,
        &user,
        ScopeSet::full_session(user.role == UserRole::Admin),
        ActorType::Human,
        false,
    )
    .await?;

    let cookie = build_session_cookie_header(
        &token,
        state.config.session_ttl_secs,
        state.config.cookie_secure,
    )?;
    let mut resp = (
        StatusCode::CREATED,
        Json(AuthSessionResponse {
            user: profile,
            expires_at_ms: session.expires_at,
        }),
    )
        .into_response();
    resp.headers_mut().insert(SET_COOKIE, cookie);
    Ok(resp)
}

async fn login_local(
    State(state): State<AuthState>,
    OptionalPeerIp(peer_ip): OptionalPeerIp,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Result<Response, AuthError> {
    let identifier = req.email.trim().to_ascii_lowercase();
    if identifier.is_empty() || req.password.is_empty() {
        return Err(AuthError::bad_request(
            "invalid_credentials",
            "email and password are required",
        ));
    }

    let client_ip = extract_client_ip(&headers, peer_ip, state.config.trust_proxy_headers);
    let rate_limit_ip = client_ip.as_deref().unwrap_or("unknown");
    state
        .rate_limiter
        .check(Some(rate_limit_ip), Some(&identifier))?;

    let user_opt = if identifier.contains('@') {
        state.repo.get_user_by_email(&identifier).await?
    } else {
        state.repo.get_user_by_username(&identifier).await?
    };

    let Some(user) = user_opt else {
        state
            .rate_limiter
            .record_failure(Some(rate_limit_ip), Some(&identifier));
        return Err(AuthError::unauthorized(
            "invalid_credentials",
            "invalid email or password",
        ));
    };

    let Some(stored_hash) = user.password_hash.clone() else {
        state
            .rate_limiter
            .record_failure(Some(rate_limit_ip), Some(&identifier));
        return Err(AuthError::unauthorized(
            "invalid_credentials",
            "invalid email or password",
        ));
    };

    let password_owned = req.password;
    let password_ok =
        tokio::task::spawn_blocking(move || verify_password(&password_owned, &stored_hash))
            .await
            .map_err(|err| {
                AuthError::Internal(format!("password verify task panicked: {err}"))
            })??;

    if !password_ok {
        state
            .rate_limiter
            .record_failure(Some(rate_limit_ip), Some(&identifier));
        return Err(AuthError::unauthorized(
            "invalid_credentials",
            "invalid email or password",
        ));
    }

    if user.disabled_at.is_some() {
        return Err(AuthError::forbidden(
            "account_disabled",
            "account has been disabled",
        ));
    }

    // Enforce TOTP MFA when enabled on the account.
    {
        let _mfa_guard = state.mfa_lock.lock().await;
        if let Some((record_id, mut totp)) = load_totp_record(state.repo.as_ref(), user.id).await?
            && totp.enabled
        {
            let totp_code = req
                .totp_code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let recovery_code = req
                .recovery_code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(code) = totp_code.or(recovery_code) else {
                return Err(AuthError::unauthorized(
                    "mfa_required",
                    "TOTP or recovery code is required to complete login",
                ));
            };

            let allow_recovery = recovery_code.is_some() || code.contains('-') || code.len() >= 8;
            if !verify_totp_or_recovery(&mut totp, code, now_unix_secs(), allow_recovery)? {
                state
                    .rate_limiter
                    .record_failure(Some(rate_limit_ip), Some(&identifier));
                return Err(AuthError::unauthorized(
                    "invalid_mfa_code",
                    "invalid TOTP or recovery code",
                ));
            }
            save_totp_record(state.repo.as_ref(), user.id, Some(record_id), &totp).await?;
        }
    }

    state.rate_limiter.record_success(&identifier);

    // Rotate any existing session presented in the incoming cookie.
    let (token, session) = issue_rotated_session(&state, &user, &headers, peer_ip, None).await?;
    let profile = build_user_profile(
        &state,
        &user,
        ScopeSet::full_session(user.role == UserRole::Admin),
        ActorType::Human,
        false,
    )
    .await?;

    let cookie = build_session_cookie_header(
        &token,
        state.config.session_ttl_secs,
        state.config.cookie_secure,
    )?;
    let mut resp = (
        StatusCode::OK,
        Json(AuthSessionResponse {
            user: profile,
            expires_at_ms: session.expires_at,
        }),
    )
        .into_response();
    resp.headers_mut().insert(SET_COOKIE, cookie);
    Ok(resp)
}

async fn logout(State(state): State<AuthState>, auth: AuthContext) -> Result<Response, AuthError> {
    if let Some(session_id) = auth.session_id {
        state
            .repo
            .revoke_session(session_id, now_timestamp())
            .await?;
    }
    let clear_cookie = build_clear_session_cookie_header(state.config.cookie_secure)?;
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut().insert(SET_COOKIE, clear_cookie);
    Ok(resp)
}

async fn get_me(
    State(state): State<AuthState>,
    auth: AuthContext,
) -> Result<Json<UserProfileResponse>, AuthError> {
    let Some(user) = state.repo.get_user_by_id(auth.user_id).await? else {
        return Err(AuthError::unauthorized("user_not_found", "user not found"));
    };
    let profile = build_user_profile(
        &state,
        &user,
        auth.scopes,
        auth.actor_type,
        auth.forbid_hard_delete,
    )
    .await?;
    Ok(Json(profile))
}

// ============================================================================
// Handlers: TOTP MFA
// ============================================================================

async fn totp_setup(
    State(state): State<AuthState>,
    auth: AuthContext,
) -> Result<Json<TotpSetupResponse>, AuthError> {
    ensure_session_or_admin(&auth)?;
    let Some(user) = state.repo.get_user_by_id(auth.user_id).await? else {
        return Err(AuthError::unauthorized("user_not_found", "user not found"));
    };

    let _mfa_guard = state.mfa_lock.lock().await;
    let existing = load_totp_record(state.repo.as_ref(), user.id).await?;
    if existing.as_ref().is_some_and(|(_, rec)| rec.enabled) {
        return Err(AuthError::conflict(
            "totp_already_enabled",
            "TOTP is already enabled for this account",
        ));
    }
    let enrollment =
        create_totp_enrollment(&state.config.rp_name, &user.email, TotpAlgorithm::Sha1);
    save_totp_record(
        state.repo.as_ref(),
        user.id,
        existing.map(|(id, _)| id),
        &enrollment.record,
    )
    .await?;

    Ok(Json(TotpSetupResponse {
        secret: enrollment.record.secret_b32,
        otpauth_uri: enrollment.otpauth_uri,
        recovery_codes: enrollment.recovery_codes,
    }))
}

async fn totp_verify(
    State(state): State<AuthState>,
    auth: AuthContext,
    OptionalPeerIp(peer_ip): OptionalPeerIp,
    headers: HeaderMap,
    Json(req): Json<TotpVerifyRequest>,
) -> Result<Response, AuthError> {
    ensure_session_or_admin(&auth)?;
    let code = req.code.trim();
    if code.is_empty() {
        return Err(AuthError::bad_request(
            "missing_totp_code",
            "verification code is required",
        ));
    }

    let remaining = {
        let _mfa_guard = state.mfa_lock.lock().await;
        let Some((record_id, mut record)) =
            load_totp_record(state.repo.as_ref(), auth.user_id).await?
        else {
            return Err(AuthError::not_found(
                "totp_not_configured",
                "TOTP has not been set up for this account",
            ));
        };

        // Recovery codes are only allowed once TOTP has been activated.
        let allow_recovery = record.enabled;
        if !verify_totp_or_recovery(&mut record, code, now_unix_secs(), allow_recovery)? {
            return Err(AuthError::unauthorized(
                "invalid_totp_code",
                "invalid TOTP or recovery code",
            ));
        }
        record.enabled = true;
        save_totp_record(state.repo.as_ref(), auth.user_id, Some(record_id), &record).await?;
        record.recovery_code_hashes.len()
    };

    // Rotate session token upon privilege escalation / MFA verification.
    let (new_cookie, expires_at_ms) = if let Some(current_session_id) = auth.session_id {
        let Some(user) = state.repo.get_user_by_id(auth.user_id).await? else {
            return Err(AuthError::unauthorized("user_not_found", "user not found"));
        };
        let (token, session) =
            issue_rotated_session(&state, &user, &headers, peer_ip, Some(current_session_id))
                .await?;
        let cookie = build_session_cookie_header(
            &token,
            state.config.session_ttl_secs,
            state.config.cookie_secure,
        )?;
        (Some(cookie), Some(session.expires_at))
    } else {
        (None, None)
    };

    let mut resp = (
        StatusCode::OK,
        Json(TotpVerifyResponse {
            verified: true,
            enabled: true,
            remaining_recovery_codes: remaining,
            expires_at_ms,
        }),
    )
        .into_response();
    if let Some(cookie) = new_cookie {
        resp.headers_mut().insert(SET_COOKIE, cookie);
    }
    Ok(resp)
}

// ============================================================================
// Handlers: WebAuthn Passkeys
// ============================================================================

async fn passkey_register_start(
    State(state): State<AuthState>,
    auth: AuthContext,
) -> Result<Json<PasskeyRegisterStartResponse>, AuthError> {
    ensure_session_or_admin(&auth)?;
    let Some(user) = state.repo.get_user_by_id(auth.user_id).await? else {
        return Err(AuthError::unauthorized("user_not_found", "user not found"));
    };

    let existing = list_user_passkeys(state.repo.as_ref(), user.id).await?;
    let exclude_credentials = existing.into_iter().map(|p| p.credential_id).collect();
    let challenge = state
        .passkey_challenges
        .create(PasskeyChallengeKind::Registration { user_id: user.id });

    Ok(Json(PasskeyRegisterStartResponse {
        challenge_id: challenge.challenge_id,
        challenge: challenge.challenge,
        rp: PasskeyRpInfo {
            id: rp_id_from_public_url(&state.config.public_url),
            name: state.config.rp_name.clone(),
        },
        user: PasskeyUserInfo {
            id: user.id.to_string(),
            name: user.email,
            display_name: user.display_name,
        },
        pub_key_cred_params: vec![
            PasskeyCredParam {
                cred_type: "public-key".to_string(),
                alg: -7,
            },
            PasskeyCredParam {
                cred_type: "public-key".to_string(),
                alg: -257,
            },
        ],
        exclude_credentials,
    }))
}

async fn passkey_register_finish(
    State(state): State<AuthState>,
    auth: AuthContext,
    OptionalPeerIp(peer_ip): OptionalPeerIp,
    headers: HeaderMap,
    Json(req): Json<PasskeyRegisterFinishRequest>,
) -> Result<Response, AuthError> {
    ensure_session_or_admin(&auth)?;
    let pending = state.passkey_challenges.take(&req.challenge_id)?;
    match pending.kind {
        PasskeyChallengeKind::Registration { user_id } if user_id == auth.user_id => {}
        _ => {
            return Err(AuthError::forbidden(
                "challenge_user_mismatch",
                "passkey registration challenge does not belong to the authenticated user",
            ));
        }
    }

    let allowed_origins = state.allowed_origins();
    let _client_data_hash = verify_client_data(
        &req.client_data_json,
        "webauthn.create",
        &pending.challenge,
        &allowed_origins,
    )?;

    let rp_id = rp_id_from_public_url(&state.config.public_url);
    let parsed = parse_attestation_object(&req.attestation_object, &rp_id)?;

    let now = now_timestamp();
    let label = req
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Passkey")
        .to_string();

    let record = PasskeyRecord {
        credential_id: parsed.credential_id.clone(),
        user_id: auth.user_id,
        label: label.clone(),
        public_key: parsed.public_key,
        sign_count: parsed.sign_count,
        created_at: now,
        last_used_at: None,
    };

    {
        let _mfa_guard = state.mfa_lock.lock().await;
        save_passkey(state.repo.as_ref(), &record).await?;
    }

    // Rotate session cookie on credential enrollment.
    let (new_cookie, expires_at_ms) = if let Some(current_session_id) = auth.session_id {
        let Some(user) = state.repo.get_user_by_id(auth.user_id).await? else {
            return Err(AuthError::unauthorized("user_not_found", "user not found"));
        };
        let (token, session) =
            issue_rotated_session(&state, &user, &headers, peer_ip, Some(current_session_id))
                .await?;
        let cookie = build_session_cookie_header(
            &token,
            state.config.session_ttl_secs,
            state.config.cookie_secure,
        )?;
        (Some(cookie), Some(session.expires_at))
    } else {
        (None, None)
    };

    let mut resp = (
        StatusCode::CREATED,
        Json(PasskeyRegisterFinishResponse {
            credential_id: record.credential_id,
            label,
            sign_count: record.sign_count,
            created_at: now,
            expires_at_ms,
        }),
    )
        .into_response();
    if let Some(cookie) = new_cookie {
        resp.headers_mut().insert(SET_COOKIE, cookie);
    }
    Ok(resp)
}

async fn passkey_login_start(
    State(state): State<AuthState>,
    body: Option<Json<PasskeyLoginStartRequest>>,
) -> Result<Json<PasskeyLoginStartResponse>, AuthError> {
    let email_hint = body
        .and_then(|Json(req)| req.email)
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| !e.is_empty());

    let (user_id_hint, allow_credentials) = if let Some(email) = email_hint {
        if let Some(user) = state.repo.get_user_by_email(&email).await? {
            let passkeys = list_user_passkeys(state.repo.as_ref(), user.id).await?;
            let ids = passkeys.into_iter().map(|p| p.credential_id).collect();
            (Some(user.id), ids)
        } else {
            (None, Vec::new())
        }
    } else {
        (None, Vec::new())
    };

    let challenge = state
        .passkey_challenges
        .create(PasskeyChallengeKind::Authentication {
            user_id: user_id_hint,
        });

    Ok(Json(PasskeyLoginStartResponse {
        challenge_id: challenge.challenge_id,
        challenge: challenge.challenge,
        rp_id: rp_id_from_public_url(&state.config.public_url),
        allow_credentials,
    }))
}

async fn passkey_login_finish(
    State(state): State<AuthState>,
    OptionalPeerIp(peer_ip): OptionalPeerIp,
    headers: HeaderMap,
    Json(req): Json<PasskeyLoginFinishRequest>,
) -> Result<Response, AuthError> {
    let client_ip = extract_client_ip(&headers, peer_ip, state.config.trust_proxy_headers);
    let rate_limit_ip = client_ip.as_deref().unwrap_or("unknown");
    state.rate_limiter.check(Some(rate_limit_ip), None)?;

    let pending = match state.passkey_challenges.take(&req.challenge_id) {
        Ok(entry) => entry,
        Err(err) => {
            state.rate_limiter.record_failure(Some(rate_limit_ip), None);
            return Err(err);
        }
    };
    let expected_user_id = match pending.kind {
        PasskeyChallengeKind::Authentication { user_id } => user_id,
        PasskeyChallengeKind::Registration { .. } => {
            state.rate_limiter.record_failure(Some(rate_limit_ip), None);
            return Err(AuthError::bad_request(
                "invalid_passkey_challenge",
                "challenge was issued for registration, not authentication",
            ));
        }
    };

    let allowed_origins = state.allowed_origins();
    let client_data_hash = match verify_client_data(
        &req.client_data_json,
        "webauthn.get",
        &pending.challenge,
        &allowed_origins,
    ) {
        Ok(hash) => hash,
        Err(err) => {
            state.rate_limiter.record_failure(Some(rate_limit_ip), None);
            return Err(err);
        }
    };

    let rp_id = rp_id_from_public_url(&state.config.public_url);
    let user_id = {
        let _mfa_guard = state.mfa_lock.lock().await;
        let Some((row_id, mut stored)) =
            get_passkey_by_credential_id(state.repo.as_ref(), &req.credential_id).await?
        else {
            state.rate_limiter.record_failure(Some(rate_limit_ip), None);
            return Err(AuthError::unauthorized(
                "unknown_passkey",
                "unknown passkey credential",
            ));
        };

        if let Some(hint_uid) = expected_user_id
            && stored.user_id != hint_uid
        {
            state.rate_limiter.record_failure(Some(rate_limit_ip), None);
            return Err(AuthError::unauthorized(
                "passkey_user_mismatch",
                "passkey does not belong to the requested account",
            ));
        }

        let new_sign_count = match verify_assertion(
            &req.authenticator_data,
            &client_data_hash,
            &req.signature,
            &rp_id,
            &stored,
        ) {
            Ok(cnt) => cnt,
            Err(err) => {
                state.rate_limiter.record_failure(Some(rate_limit_ip), None);
                return Err(err);
            }
        };

        stored.sign_count = new_sign_count;
        stored.last_used_at = Some(now_timestamp());
        replace_passkey(state.repo.as_ref(), row_id, &stored).await?;
        stored.user_id
    };

    let Some(user) = state.repo.get_user_by_id(user_id).await? else {
        return Err(AuthError::unauthorized("user_not_found", "user not found"));
    };
    if user.disabled_at.is_some() {
        return Err(AuthError::forbidden(
            "account_disabled",
            "account has been disabled",
        ));
    }

    let (token, session) = issue_rotated_session(&state, &user, &headers, peer_ip, None).await?;
    let profile = build_user_profile(
        &state,
        &user,
        ScopeSet::full_session(user.role == UserRole::Admin),
        ActorType::Human,
        false,
    )
    .await?;

    let cookie = build_session_cookie_header(
        &token,
        state.config.session_ttl_secs,
        state.config.cookie_secure,
    )?;
    let mut resp = (
        StatusCode::OK,
        Json(AuthSessionResponse {
            user: profile,
            expires_at_ms: session.expires_at,
        }),
    )
        .into_response();
    resp.headers_mut().insert(SET_COOKIE, cookie);
    Ok(resp)
}

// ============================================================================
// Handlers: OIDC Discovery + PKCE SSO
// ============================================================================

async fn oidc_login(
    State(state): State<AuthState>,
    Query(query): Query<OidcLoginQuery>,
) -> Result<Response, AuthError> {
    let Some(oidc) = &state.oidc else {
        return Err(AuthError::service_unavailable(
            "oidc_not_configured",
            "OIDC SSO is not configured on this server",
        ));
    };

    let redirect = oidc.start_login().await?;
    if query.format.as_deref() == Some("json") {
        return Ok((
            StatusCode::OK,
            Json(OidcLoginJsonResponse {
                authorization_url: redirect.authorization_url,
                state: redirect.state,
            }),
        )
            .into_response());
    }

    let location = HeaderValue::from_str(&redirect.authorization_url)
        .map_err(|err| AuthError::Internal(format!("invalid OIDC redirect URL: {err}")))?;
    let mut resp = StatusCode::FOUND.into_response();
    resp.headers_mut().insert(LOCATION, location);
    Ok(resp)
}

async fn oidc_callback(
    State(state): State<AuthState>,
    OptionalPeerIp(peer_ip): OptionalPeerIp,
    headers: HeaderMap,
    Query(query): Query<OidcCallbackQuery>,
) -> Result<Response, AuthError> {
    let Some(oidc) = &state.oidc else {
        return Err(AuthError::service_unavailable(
            "oidc_not_configured",
            "OIDC SSO is not configured on this server",
        ));
    };

    let claims = oidc.complete_callback(&query.code, &query.state).await?;
    let user = resolve_or_provision_oidc_user(&state, &claims).await?;

    let (token, session) = issue_rotated_session(&state, &user, &headers, peer_ip, None).await?;
    let profile = build_user_profile(
        &state,
        &user,
        ScopeSet::full_session(user.role == UserRole::Admin),
        ActorType::Human,
        false,
    )
    .await?;

    let cookie = build_session_cookie_header(
        &token,
        state.config.session_ttl_secs,
        state.config.cookie_secure,
    )?;
    let mut resp = (
        StatusCode::OK,
        Json(AuthSessionResponse {
            user: profile,
            expires_at_ms: session.expires_at,
        }),
    )
        .into_response();
    resp.headers_mut().insert(SET_COOKIE, cookie);
    Ok(resp)
}

async fn resolve_or_provision_oidc_user(
    state: &AuthState,
    claims: &VerifiedOidcClaims,
) -> Result<User, AuthError> {
    let now = now_timestamp();

    // 1. Existing linked OIDC identity.
    if let Some(identity) = state
        .repo
        .get_oidc_identity(&claims.provider, &claims.subject)
        .await?
    {
        let Some(user) = state.repo.get_user_by_id(identity.user_id).await? else {
            return Err(AuthError::unauthorized(
                "user_not_found",
                "linked OIDC user no longer exists",
            ));
        };
        if user.disabled_at.is_some() {
            return Err(AuthError::forbidden(
                "account_disabled",
                "account has been disabled",
            ));
        }
        return Ok(user);
    }

    // 2. Auto-link to an existing user when the IdP asserts a verified email address.
    if claims.email_verified
        && let Some(email) = &claims.email
        && let Some(existing_user) = state.repo.get_user_by_email(email).await?
    {
        if existing_user.disabled_at.is_some() {
            return Err(AuthError::forbidden(
                "account_disabled",
                "account has been disabled",
            ));
        }
        let link = OidcIdentity {
            id: Uuid::now_v7(),
            user_id: existing_user.id,
            provider: claims.provider.clone(),
            subject: claims.subject.clone(),
            email: Some(email.clone()),
            created_at: now,
            updated_at: now,
        };
        state.repo.create_oidc_identity(&link).await?;
        return Ok(existing_user);
    }

    // 3. JIT user provisioning respecting first-user bootstrap and signup policy.
    let _bootstrap_guard = state.bootstrap_lock.lock().await;
    let is_first_user = state.repo.list_users().await?.is_empty();
    let role = if is_first_user {
        UserRole::Admin
    } else {
        match state.config.signup_policy {
            SignupPolicy::Open => UserRole::Member,
            SignupPolicy::Closed => {
                return Err(AuthError::forbidden(
                    "signup_disabled",
                    "new OIDC user provisioning is disabled by signup policy",
                ));
            }
            SignupPolicy::InviteOnly => {
                return Err(AuthError::forbidden(
                    "invite_required",
                    "account provisioning requires an invitation",
                ));
            }
        }
    };

    let email = claims
        .email
        .clone()
        .unwrap_or_else(|| format!("{}@{}.oidc.local", claims.subject, claims.provider));
    let base_username = claims
        .preferred_username
        .as_deref()
        .or_else(|| email.split('@').next())
        .unwrap_or("user");
    let username = derive_unique_username(state, base_username).await?;
    let display_name = claims.name.clone().unwrap_or_else(|| username.clone());

    let user = User {
        id: UserId::new(),
        email: email.clone(),
        username,
        display_name,
        password_hash: None,
        role,
        disabled_at: None,
        created_at: now,
        updated_at: now,
    };
    state.repo.create_user(&user).await?;

    let link = OidcIdentity {
        id: Uuid::now_v7(),
        user_id: user.id,
        provider: claims.provider.clone(),
        subject: claims.subject.clone(),
        email: Some(email),
        created_at: now,
        updated_at: now,
    };
    state.repo.create_oidc_identity(&link).await?;
    Ok(user)
}

// ============================================================================
// Handlers: Scoped Personal Access Tokens (PATs)
// ============================================================================

async fn list_tokens(
    State(state): State<AuthState>,
    auth: AuthContext,
) -> Result<Json<ListTokensResponse>, AuthError> {
    if !auth.is_session() {
        auth.require_any_scope(&[Scope::Read, Scope::Admin])?;
    }
    let pats = state.repo.list_pats(auth.user_id).await?;
    let items = pats
        .into_iter()
        .filter(|p| p.revoked_at.is_none())
        .map(pat_to_summary)
        .collect();
    Ok(Json(ListTokensResponse { items }))
}

async fn create_token(
    State(state): State<AuthState>,
    auth: AuthContext,
    Json(req): Json<CreateTokenRequest>,
) -> Result<impl IntoResponse, AuthError> {
    ensure_session_or_admin(&auth)?;

    let name = req.name.trim().to_string();
    if name.is_empty() || name.len() > 128 {
        return Err(AuthError::bad_request(
            "invalid_token_name",
            "token name must be between 1 and 128 characters",
        ));
    }
    if req.scopes.is_empty() {
        return Err(AuthError::bad_request(
            "empty_scopes",
            "at least one scope must be specified",
        ));
    }

    let requested_scopes = ScopeSet::parse_strings(&req.scopes)?;
    let Some(user) = state.repo.get_user_by_id(auth.user_id).await? else {
        return Err(AuthError::unauthorized("user_not_found", "user not found"));
    };
    if requested_scopes.contains(Scope::Admin) && user.role != UserRole::Admin {
        return Err(AuthError::forbidden(
            "admin_role_required",
            "only admin accounts can create tokens with the 'admin' scope",
        ));
    }
    if auth.is_pat() && !requested_scopes.is_covered_by(&auth.scopes) {
        return Err(AuthError::forbidden(
            "scope_escalation_forbidden",
            "a PAT cannot mint scopes it does not possess",
        ));
    }

    let now = now_timestamp();
    if let Some(expires_at) = req.expires_at
        && expires_at <= now
    {
        return Err(AuthError::bad_request(
            "invalid_expires_at",
            "token expiration timestamp must be in the future",
        ));
    }

    let generated = generate_pat();
    let pat = PersonalAccessToken {
        id: Uuid::now_v7(),
        user_id: auth.user_id,
        name,
        token_prefix: generated.prefix,
        token_hash: generated.hash,
        scopes: requested_scopes.to_strings(),
        expires_at: req.expires_at,
        revoked_at: None,
        last_used_at: None,
        created_at: now,
    };
    state.repo.create_pat(&pat).await?;

    Ok((
        StatusCode::CREATED,
        Json(CreatedTokenResponse {
            token: generated.plaintext,
            summary: pat_to_summary(pat),
        }),
    ))
}

async fn revoke_token(
    State(state): State<AuthState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AuthError> {
    ensure_session_or_admin(&auth)?;

    let user_pats = state.repo.list_pats(auth.user_id).await?;
    let Some(target) = user_pats.into_iter().find(|p| p.id == id) else {
        return Err(AuthError::not_found(
            "token_not_found",
            "personal access token not found",
        ));
    };
    if target.revoked_at.is_some() {
        return Err(AuthError::not_found(
            "token_not_found",
            "personal access token already revoked",
        ));
    }

    state.repo.revoke_pat(id, now_timestamp()).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ============================================================================
// Internal Helpers
// ============================================================================

fn pat_to_summary(pat: PersonalAccessToken) -> PersonalTokenSummary {
    PersonalTokenSummary {
        id: pat.id,
        name: pat.name,
        token_prefix: pat.token_prefix,
        scopes: pat.scopes,
        expires_at: pat.expires_at,
        last_used_at: pat.last_used_at,
        created_at: pat.created_at,
    }
}

fn ensure_session_or_admin(auth: &AuthContext) -> Result<(), AuthError> {
    if auth.is_session() || auth.scopes.contains(Scope::Admin) {
        Ok(())
    } else {
        Err(AuthError::forbidden(
            "session_or_admin_required",
            "this endpoint requires an interactive session or an admin token",
        ))
    }
}

async fn issue_rotated_session(
    state: &AuthState,
    user: &User,
    headers: &HeaderMap,
    peer_ip: Option<IpAddr>,
    explicit_previous_session: Option<Uuid>,
) -> Result<(String, crate::db::UserSession), AuthError> {
    let previous_session_id = if let Some(sid) = explicit_previous_session {
        Some(sid)
    } else if let Some(old_cookie) = extract_cookie_value(headers, SESSION_COOKIE_NAME) {
        let old_hash = sha256_hex(old_cookie.as_bytes());
        state
            .repo
            .get_session_by_token_hash(&old_hash)
            .await?
            .map(|s| s.id)
    } else {
        None
    };

    let user_agent = headers
        .get(USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(256).collect::<String>());
    let ip_address = extract_client_ip(headers, peer_ip, state.config.trust_proxy_headers);

    state
        .rotate_session(user.id, previous_session_id, user_agent, ip_address)
        .await
}

async fn build_user_profile(
    state: &AuthState,
    user: &User,
    scopes: ScopeSet,
    actor_type: ActorType,
    forbid_hard_delete: bool,
) -> Result<UserProfileResponse, AuthError> {
    let totp_enabled = load_totp_record(state.repo.as_ref(), user.id)
        .await?
        .is_some_and(|(_, rec)| rec.enabled);
    let passkey_count = list_user_passkeys(state.repo.as_ref(), user.id)
        .await?
        .len();

    Ok(UserProfileResponse {
        id: user.id,
        email: user.email.clone(),
        username: user.username.clone(),
        display_name: user.display_name.clone(),
        role: user.role,
        scopes: scopes.to_strings(),
        actor_type,
        forbid_hard_delete,
        totp_enabled,
        passkey_count,
    })
}

async fn enforce_signup_policy(
    state: &AuthState,
    invite_token: Option<&str>,
) -> Result<(), AuthError> {
    match state.config.signup_policy {
        SignupPolicy::Open => Ok(()),
        SignupPolicy::Closed => Err(AuthError::forbidden(
            "signup_disabled",
            "new account registration is disabled",
        )),
        SignupPolicy::InviteOnly => {
            let Some(token) = invite_token.map(str::trim).filter(|s| !s.is_empty()) else {
                return Err(AuthError::forbidden(
                    "invite_required",
                    "an invitation token is required to register",
                ));
            };
            let matched_static = state
                .config
                .invite_tokens
                .iter()
                .any(|allowed| constant_time_str_eq(allowed, token));
            if matched_static {
                return Ok(());
            }

            if let Some(store) = &state.signup_invites {
                let consumed =
                    store
                        .consume_invite(token, now_timestamp())
                        .await
                        .map_err(|err| {
                            AuthError::Internal(format!("failed to verify signup invite: {err}"))
                        })?;
                if consumed {
                    return Ok(());
                }
            }

            Err(AuthError::forbidden(
                "invalid_invite_token",
                "invalid registration invitation token",
            ))
        }
    }
}

fn normalize_and_validate_email(raw: &str) -> Result<String, AuthError> {
    let normalized = raw.trim().to_ascii_lowercase();
    let Some((local, domain)) = normalized.split_once('@') else {
        return Err(AuthError::bad_request(
            "invalid_email",
            "must provide a valid email address",
        ));
    };
    if local.is_empty()
        || domain.is_empty()
        || !domain.contains('.')
        || normalized.contains(char::is_whitespace)
        || normalized.len() > 254
    {
        return Err(AuthError::bad_request(
            "invalid_email",
            "must provide a valid email address",
        ));
    }
    Ok(normalized)
}

fn sanitize_username(raw: &str) -> Result<String, AuthError> {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == '.')
        .take(48)
        .collect();
    if cleaned.len() < 2 {
        return Err(AuthError::bad_request(
            "invalid_username",
            "username must contain at least 2 alphanumeric characters",
        ));
    }
    Ok(cleaned)
}

async fn derive_unique_username(state: &AuthState, seed: &str) -> Result<String, AuthError> {
    let local = seed.split('@').next().unwrap_or(seed);
    let base: String = local
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(32)
        .collect();
    let base = if base.len() >= 2 {
        base
    } else {
        "user".to_string()
    };

    if state.repo.get_user_by_username(&base).await?.is_none() {
        return Ok(base);
    }
    for suffix in 1u32..=100 {
        let candidate = format!("{base}_{suffix}");
        if state.repo.get_user_by_username(&candidate).await?.is_none() {
            return Ok(candidate);
        }
    }
    let fallback = format!("{base}_{}", &Uuid::now_v7().simple().to_string()[..8]);
    Ok(fallback)
}

fn extract_client_ip(
    headers: &HeaderMap,
    peer_ip: Option<IpAddr>,
    trust_proxy_headers: bool,
) -> Option<String> {
    if trust_proxy_headers {
        // Use the rightmost valid X-Forwarded-For hop (appended by our trusted reverse proxy)
        // so clients cannot spoof arbitrary leftmost addresses to bypass per-IP rate limiting.
        if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok())
            && let Some(rightmost) = xff
                .rsplit(',')
                .map(str::trim)
                .find_map(|entry| entry.parse::<IpAddr>().ok())
        {
            return Some(rightmost.to_string());
        }
        if let Some(real_ip) = headers
            .get("x-real-ip")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .and_then(|entry| entry.parse::<IpAddr>().ok())
        {
            return Some(real_ip.to_string());
        }
    }
    peer_ip.map(|ip| ip.to_string())
}
