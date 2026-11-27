//! Security and end-to-end integration tests for authentication, MFA, passkeys, OIDC PKCE, and PATs.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::extract::{ConnectInfo, Form, State as AxumState};
use axum::http::header::{
    AUTHORIZATION, CONTENT_TYPE, COOKIE, LOCATION, ORIGIN, REFERER, SET_COOKIE,
};
use axum::http::{Method, Request, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ciborium::Value as CborValue;
use opending_core::{ActorType, Timestamp};
use p256::ecdsa::SigningKey;
use p256::ecdsa::signature::Signer as _;
use rand::rngs::OsRng;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tower::ServiceExt as _;
use url::Url;
use uuid::Uuid;

use crate::auth::crypto::{
    Argon2Config, OWASP_ARGON2_MEMORY_KIB, OWASP_ARGON2_PARALLELISM, OWASP_ARGON2_TIME_COST,
    PAT_PREFIX, constant_time_eq, generate_pat, generate_session_token, hash_password,
    now_timestamp, now_unix_secs, sha256_bytes, sha256_hex, verify_password,
};
use crate::auth::extractor::{
    AuthContext, SESSION_COOKIE_NAME, ScopeGuardState, require_scope_middleware,
};
use crate::auth::mfa::{TotpAlgorithm, compute_totp_code, verify_totp_code};
use crate::auth::oidc::{
    DiscoveryDocument, JwkKey, JwksDocument, OidcProviderConfig, OidcService, pkce_s256_challenge,
};
use crate::auth::rate_limit::{LoginRateLimiter, RateLimitConfig};
use crate::auth::routes::{
    AuthProvidersResponse, AuthSessionResponse, CreatedTokenResponse, ListTokensResponse,
    PasskeyLoginStartResponse, PasskeyRegisterFinishResponse, PasskeyRegisterStartResponse,
    TotpSetupResponse, TotpVerifyResponse, UserProfileResponse, router,
};
use crate::auth::{AuthConfig, AuthState, Scope, parse_allow_signup};
use crate::config::{ServerConfig, SignupPolicy};
use crate::db::{PersonalAccessToken, Repository, SqliteRepository, UserRole, UserSession};

const TEST_ORIGIN: &str = "http://localhost:8080";

async fn test_repo() -> Arc<dyn Repository> {
    let repo = SqliteRepository::connect("sqlite::memory:", 1)
        .await
        .expect("in-memory sqlite should connect");
    Arc::new(repo)
}

fn fast_test_auth_config(signup_policy: SignupPolicy) -> AuthConfig {
    AuthConfig {
        public_url: TEST_ORIGIN.to_string(),
        signup_policy,
        // Keep Argon2id fast in tests while crypto unit tests verify OWASP defaults directly.
        argon2: Argon2Config {
            memory_kib: 1024,
            time_cost: 1,
            parallelism: 1,
        },
        rate_limit: RateLimitConfig {
            max_ip_attempts: 20,
            max_account_attempts: 4,
            window_secs: 60,
            max_tracked_keys: 128,
        },
        last_used_throttle_secs: 0,
        ..AuthConfig::default()
    }
}

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    headers: Vec<(&str, String)>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = match body {
        Some(val) => builder
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(val.to_string()))
            .expect("request should build"),
        None => builder.body(Body::empty()).expect("request should build"),
    };
    let resp = app.clone().oneshot(req).await.expect("oneshot failed");
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("body read failed");
    let json_val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, resp_headers, json_val)
}

fn extract_session_cookie_from_response(headers: &axum::http::HeaderMap) -> (String, String) {
    let raw = headers
        .get(SET_COOKIE)
        .expect("expected Set-Cookie header")
        .to_str()
        .expect("valid header string")
        .to_string();
    let first_pair = raw.split(';').next().expect("cookie key=value pair");
    let (name, val) = first_pair.split_once('=').expect("cookie =");
    assert_eq!(name.trim(), SESSION_COOKIE_NAME);
    (val.trim().to_string(), raw)
}

async fn register_user(
    app: &Router,
    email: &str,
    password: &str,
    invite_token: Option<&str>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut payload = json!({
        "email": email,
        "password": password,
        "display_name": email.split('@').next().unwrap_or("User")
    });
    if let Some(inv) = invite_token {
        payload["invite_token"] = json!(inv);
    }
    send_json(
        app,
        Method::POST,
        "/api/v1/auth/register",
        Some(payload),
        vec![],
    )
    .await
}

// ============================================================================
// 1. Crypto & Config Unit Security Tests
// ============================================================================

#[test]
fn argon2id_uses_owasp_defaults_and_redacts_secrets() {
    let password = "correct-horse-battery-staple-99!";
    let hash1 = hash_password(password).expect("argon2id hash should succeed");
    let hash2 = hash_password(password).expect("second argon2id hash should succeed");

    // Different random salts produce distinct PHC hashes.
    assert_ne!(hash1, hash2);
    assert!(hash1.starts_with(&format!(
        "$argon2id$v=19$m={OWASP_ARGON2_MEMORY_KIB},t={OWASP_ARGON2_TIME_COST},p={OWASP_ARGON2_PARALLELISM}$"
    )));
    assert!(!hash1.contains(password));
    assert!(verify_password(password, &hash1).expect("verify ok"));
    assert!(!verify_password("wrong-password-123", &hash1).expect("verify ok"));

    // PAT format and Debug redaction.
    let pat = generate_pat();
    assert!(pat.plaintext.starts_with(PAT_PREFIX));
    assert_eq!(pat.hash, sha256_hex(pat.plaintext.as_bytes()));
    assert!(constant_time_eq(
        pat.hash.as_bytes(),
        sha256_hex(pat.plaintext.as_bytes()).as_bytes()
    ));
    assert!(!constant_time_eq(pat.hash.as_bytes(), b"different"));
    let dbg = format!("{pat:?}");
    assert!(!dbg.contains(&pat.plaintext));
    assert!(dbg.contains("[REDACTED]"));
}

#[test]
fn auth_config_parses_allow_signup_env_modes() {
    assert_eq!(parse_allow_signup("false").unwrap(), SignupPolicy::Closed);
    assert_eq!(
        parse_allow_signup("invite").unwrap(),
        SignupPolicy::InviteOnly
    );
    assert_eq!(parse_allow_signup("open").unwrap(), SignupPolicy::Open);
    assert!(parse_allow_signup("bogus").is_err());

    let server = ServerConfig::default();
    let cfg = AuthConfig::from_lookup(&server, |k| match k {
        "OPENDING_ALLOW_SIGNUP" => Some("false".to_string()),
        "OPENDING_INVITE_TOKENS" => Some("inv-1, inv-2".to_string()),
        _ => None,
    })
    .expect("auth config should parse");
    assert_eq!(cfg.signup_policy, SignupPolicy::Closed);
    assert_eq!(cfg.invite_tokens, vec!["inv-1", "inv-2"]);
}

#[test]
fn rate_limiter_enforces_bounded_memory() {
    let limiter = LoginRateLimiter::new(RateLimitConfig {
        max_ip_attempts: 3,
        max_account_attempts: 2,
        window_secs: 60,
        max_tracked_keys: 5,
    });
    for i in 0..25 {
        limiter.record_failure(
            Some(&format!("10.0.0.{i}")),
            Some(&format!("user{i}@example.com")),
        );
    }
    let (ip_count, acct_count) = limiter.tracked_counts();
    assert!(ip_count <= 5);
    assert!(acct_count <= 5);
}

// ============================================================================
// 2. Local Registration, Bootstrap, Signup Policies, Login & Brute-Force 429
// ============================================================================

#[tokio::test]
async fn first_user_bootstrap_allowed_even_when_signup_closed_and_enforces_policy() {
    let repo = test_repo().await;
    let state = AuthState::new(repo.clone(), fast_test_auth_config(SignupPolicy::Closed))
        .expect("auth state");
    let app = router(state);

    // Providers endpoint indicates bootstrap_required = true initially.
    let (status, _, body) =
        send_json(&app, Method::GET, "/api/v1/auth/providers", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let providers: AuthProvidersResponse = serde_json::from_value(body).unwrap();
    assert!(providers.local.enabled);
    assert_eq!(providers.signup_policy, SignupPolicy::Closed);
    assert!(providers.bootstrap_required);
    assert!(!providers.oidc.enabled);

    // First user succeeds even under Closed policy and receives Admin role.
    let (status, headers, body) =
        register_user(&app, "admin@example.com", "AdminPass!1234", None).await;
    assert_eq!(status, StatusCode::CREATED);
    let session: AuthSessionResponse = serde_json::from_value(body).unwrap();
    assert_eq!(session.user.role, UserRole::Admin);
    let (_, raw_cookie) = extract_session_cookie_from_response(&headers);
    assert!(raw_cookie.contains("HttpOnly"));
    assert!(raw_cookie.contains("SameSite=Lax"));

    // Plaintext password must NEVER be stored in DB.
    let stored = repo
        .get_user_by_email("admin@example.com")
        .await
        .unwrap()
        .unwrap();
    let stored_hash = stored.password_hash.unwrap();
    assert!(stored_hash.starts_with("$argon2id$"));
    assert!(!stored_hash.contains("AdminPass!1234"));

    // Second user is blocked with 403 Forbidden under Closed policy.
    let (status, _, body) =
        register_user(&app, "second@example.com", "SecondPass!1234", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "signup_disabled");

    // Invite-only policy test.
    let repo2 = test_repo().await;
    let mut invite_cfg = fast_test_auth_config(SignupPolicy::InviteOnly);
    invite_cfg.invite_tokens = vec!["secret-invite-42".to_string()];
    let app2 = router(AuthState::new(repo2, invite_cfg).unwrap());
    let (s1, _, _) = register_user(&app2, "first@example.com", "FirstPass!1234", None).await;
    assert_eq!(s1, StatusCode::CREATED);
    let (s2, _, _) = register_user(&app2, "noinv@example.com", "SecondPass!1234", None).await;
    assert_eq!(s2, StatusCode::FORBIDDEN);
    let (s3, _, _) = register_user(
        &app2,
        "invited@example.com",
        "InvitedPass!1234",
        Some("secret-invite-42"),
    )
    .await;
    assert_eq!(s3, StatusCode::CREATED);
}

#[tokio::test]
async fn login_wrong_password_brute_force_429_and_session_rotation() {
    let repo = test_repo().await;
    let mut cfg = fast_test_auth_config(SignupPolicy::Open);
    cfg.trust_proxy_headers = true;
    cfg.rate_limit.max_account_attempts = 3;
    cfg.rate_limit.max_ip_attempts = 6;
    let state = AuthState::new(repo, cfg).unwrap();
    let app = router(state);

    let (status, reg_headers, _) =
        register_user(&app, "alice@example.com", "AliceSecret!123", None).await;
    assert_eq!(status, StatusCode::CREATED);
    let (initial_cookie, _) = extract_session_cookie_from_response(&reg_headers);

    // 3 wrong passwords return 401; 4th triggers 429 Too Many Requests with Retry-After.
    for _ in 0..3 {
        let (st, _, _) = send_json(
            &app,
            Method::POST,
            "/api/v1/auth/login",
            Some(json!({ "email": "alice@example.com", "password": "wrong-password" })),
            vec![("x-forwarded-for", "203.0.113.10".to_string())],
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }
    let (st_429, hdr_429, body_429) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({ "email": "alice@example.com", "password": "AliceSecret!123" })),
        vec![("x-forwarded-for", "203.0.113.10".to_string())],
    )
    .await;
    assert_eq!(st_429, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body_429["code"], "rate_limited");
    assert!(hdr_429.get("retry-after").is_some());

    // Register Bob and verify session rotation on fresh login while carrying an existing cookie.
    let (st_bob, bob_reg_hdr, _) =
        register_user(&app, "bob@example.com", "BobSecret!1234", None).await;
    assert_eq!(st_bob, StatusCode::CREATED);
    let (bob_old_cookie, _) = extract_session_cookie_from_response(&bob_reg_hdr);

    let (st_login, login_hdr, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({ "email": "bob@example.com", "password": "BobSecret!1234" })),
        vec![(
            COOKIE.as_str(),
            format!("{SESSION_COOKIE_NAME}={bob_old_cookie}"),
        )],
    )
    .await;
    assert_eq!(st_login, StatusCode::OK);
    let (bob_new_cookie, _) = extract_session_cookie_from_response(&login_hdr);
    assert_ne!(bob_old_cookie, bob_new_cookie);

    // Old rotated session is immediately revoked -> 401.
    let (st_old, _, _) = send_json(
        &app,
        Method::GET,
        "/api/v1/auth/me",
        None,
        vec![(
            COOKIE.as_str(),
            format!("{SESSION_COOKIE_NAME}={bob_old_cookie}"),
        )],
    )
    .await;
    assert_eq!(st_old, StatusCode::UNAUTHORIZED);

    // New rotated session works -> 200.
    let (st_new, _, me_body) = send_json(
        &app,
        Method::GET,
        "/api/v1/auth/me",
        None,
        vec![(
            COOKIE.as_str(),
            format!("{SESSION_COOKIE_NAME}={bob_new_cookie}"),
        )],
    )
    .await;
    assert_eq!(st_new, StatusCode::OK);
    let me: UserProfileResponse = serde_json::from_value(me_body).unwrap();
    assert_eq!(me.email, "bob@example.com");

    // Alice's original session cookie still works for GET /me (independent user).
    let (st_alice_me, _, _) = send_json(
        &app,
        Method::GET,
        "/api/v1/auth/me",
        None,
        vec![(
            COOKIE.as_str(),
            format!("{SESSION_COOKIE_NAME}={initial_cookie}"),
        )],
    )
    .await;
    assert_eq!(st_alice_me, StatusCode::OK);

    // Logout revokes Bob's new session.
    let (st_logout, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/logout",
        None,
        vec![
            (
                COOKIE.as_str(),
                format!("{SESSION_COOKIE_NAME}={bob_new_cookie}"),
            ),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_logout, StatusCode::NO_CONTENT);

    let (st_after_logout, _, _) = send_json(
        &app,
        Method::GET,
        "/api/v1/auth/me",
        None,
        vec![(
            COOKIE.as_str(),
            format!("{SESSION_COOKIE_NAME}={bob_new_cookie}"),
        )],
    )
    .await;
    assert_eq!(st_after_logout, StatusCode::UNAUTHORIZED);
}

// ============================================================================
// 3. CSRF Protection for Cookies vs Exemption for Bearer PATs
// ============================================================================

#[tokio::test]
async fn csrf_rejects_cross_origin_cookie_post_but_exempts_bearer_pat() {
    let repo = test_repo().await;
    let state = AuthState::new(repo, fast_test_auth_config(SignupPolicy::Open)).unwrap();
    let app = router(state);

    let (st, hdr, _) = register_user(&app, "csrf@example.com", "CsrfPass!1234", None).await;
    assert_eq!(st, StatusCode::CREATED);
    let (cookie, _) = extract_session_cookie_from_response(&hdr);

    // Cross-origin cookie POST -> 403 Forbidden.
    let (st_evil, _, body_evil) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "evil", "scopes": ["read"] })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (ORIGIN.as_str(), "https://evil.attacker.example".to_string()),
        ],
    )
    .await;
    assert_eq!(st_evil, StatusCode::FORBIDDEN);
    assert_eq!(body_evil["code"], "csrf_origin_mismatch");

    // Missing Origin and Referer on cookie POST -> 403 Forbidden.
    let (st_missing, _, body_missing) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "no-origin", "scopes": ["read"] })),
        vec![(COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}"))],
    )
    .await;
    assert_eq!(st_missing, StatusCode::FORBIDDEN);
    assert_eq!(body_missing["code"], "csrf_origin_missing");

    // Valid Referer fallback on cookie POST -> 201 Created (admin PAT for CSRF exemption test).
    let (st_ok, _, pat_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "admin-cli", "scopes": ["admin", "read"] })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (REFERER.as_str(), format!("{TEST_ORIGIN}/settings/tokens")),
        ],
    )
    .await;
    assert_eq!(st_ok, StatusCode::CREATED);
    let created: CreatedTokenResponse = serde_json::from_value(pat_body).unwrap();

    // Bearer PAT mutating POST with cross-origin Origin (or no Origin) is EXEMPT from CSRF -> 201!
    let (st_pat_cross, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "from-cli-cross-origin", "scopes": ["read"] })),
        vec![
            (AUTHORIZATION.as_str(), format!("Bearer {}", created.token)),
            (
                ORIGIN.as_str(),
                "https://different-client.example".to_string(),
            ),
        ],
    )
    .await;
    assert_eq!(st_pat_cross, StatusCode::CREATED);
}

// ============================================================================
// 4. TOTP Setup, Verification, Session Rotation & Single-Use Recovery Codes
// ============================================================================

#[tokio::test]
async fn totp_setup_verify_login_and_single_use_recovery_codes() {
    let repo = test_repo().await;
    let state = AuthState::new(repo.clone(), fast_test_auth_config(SignupPolicy::Open)).unwrap();
    let app = router(state);

    let (st, reg_hdr, _) = register_user(&app, "mfa@example.com", "MfaPass!12345", None).await;
    assert_eq!(st, StatusCode::CREATED);
    let (cookie1, _) = extract_session_cookie_from_response(&reg_hdr);

    // Setup TOTP.
    let (st_setup, _, setup_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/totp/setup",
        None,
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie1}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_setup, StatusCode::OK);
    let setup: TotpSetupResponse = serde_json::from_value(setup_body).unwrap();
    assert!(setup.otpauth_uri.starts_with("otpauth://totp/"));
    assert!(setup.otpauth_uri.contains(&setup.secret));
    assert_eq!(setup.recovery_codes.len(), 8);

    // Ensure plaintext recovery codes are NOT stored in DB.
    let user = repo
        .get_user_by_email("mfa@example.com")
        .await
        .unwrap()
        .unwrap();
    let raw_identities = repo.list_oidc_identities(user.id).await.unwrap();
    let totp_blob = raw_identities[0].email.as_deref().unwrap();
    for code in &setup.recovery_codes {
        assert!(
            !totp_blob.contains(code),
            "plaintext recovery code leaked in DB"
        );
    }

    // Wrong TOTP code rejected.
    let (st_bad, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/totp/verify",
        Some(json!({ "code": "000000" })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie1}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_bad, StatusCode::UNAUTHORIZED);

    // Compute live RFC 6238 code and verify -> enables TOTP and rotates session cookie!
    let now_s = now_unix_secs();
    let live_code = compute_totp_code(&setup.secret, now_s, TotpAlgorithm::Sha1, 6, 30).unwrap();
    assert!(
        verify_totp_code(
            &setup.secret,
            &live_code,
            now_s + 30,
            TotpAlgorithm::Sha1,
            6,
            30,
            1
        )
        .unwrap()
        .is_some()
    );

    let (st_ver, ver_hdr, ver_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/totp/verify",
        Some(json!({ "code": live_code })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie1}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_ver, StatusCode::OK);
    let verified: TotpVerifyResponse = serde_json::from_value(ver_body).unwrap();
    assert!(verified.verified && verified.enabled);
    assert_eq!(verified.remaining_recovery_codes, 8);
    let (cookie2, _) = extract_session_cookie_from_response(&ver_hdr);
    assert_ne!(cookie1, cookie2, "session must rotate on TOTP verify");

    // Pre-MFA cookie is now revoked.
    let (st_old, _, _) = send_json(
        &app,
        Method::GET,
        "/api/v1/auth/me",
        None,
        vec![(COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie1}"))],
    )
    .await;
    assert_eq!(st_old, StatusCode::UNAUTHORIZED);

    // Password login without MFA code fails with mfa_required.
    let (st_no_mfa, _, body_no_mfa) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({ "email": "mfa@example.com", "password": "MfaPass!12345" })),
        vec![],
    )
    .await;
    assert_eq!(st_no_mfa, StatusCode::UNAUTHORIZED);
    assert_eq!(body_no_mfa["code"], "mfa_required");

    // Replaying the exact same TOTP code in the same 30s step is rejected!
    let (st_replay, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({
            "email": "mfa@example.com",
            "password": "MfaPass!12345",
            "totp_code": live_code
        })),
        vec![],
    )
    .await;
    assert_eq!(st_replay, StatusCode::UNAUTHORIZED);

    // Single-use recovery code succeeds ONCE, then fails on replay.
    let recovery = setup.recovery_codes[0].clone();
    let (st_rec_ok, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({
            "email": "mfa@example.com",
            "password": "MfaPass!12345",
            "recovery_code": recovery
        })),
        vec![],
    )
    .await;
    assert_eq!(st_rec_ok, StatusCode::OK);

    let (st_rec_replay, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({
            "email": "mfa@example.com",
            "password": "MfaPass!12345",
            "recovery_code": recovery
        })),
        vec![],
    )
    .await;
    assert_eq!(st_rec_replay, StatusCode::UNAUTHORIZED);
}

// ============================================================================
// 5. WebAuthn Passkey Registration & Assertion Flow (Real ES256 + CBOR/COSE)
// ============================================================================

fn build_es256_attestation_object(
    rp_id: &str,
    credential_id: &[u8],
    signing_key: &SigningKey,
    sign_count: u32,
) -> String {
    let verifying = signing_key.verifying_key();
    let encoded = verifying.to_encoded_point(false);
    let x = encoded.x().expect("x coord").as_slice().to_vec();
    let y = encoded.y().expect("y coord").as_slice().to_vec();

    let cose_map = CborValue::Map(vec![
        (CborValue::Integer(1.into()), CborValue::Integer(2.into())), // kty: EC2
        (
            CborValue::Integer(3.into()),
            CborValue::Integer((-7).into()),
        ), // alg: ES256
        (
            CborValue::Integer((-1).into()),
            CborValue::Integer(1.into()),
        ), // crv: P-256
        (CborValue::Integer((-2).into()), CborValue::Bytes(x)),
        (CborValue::Integer((-3).into()), CborValue::Bytes(y)),
    ]);
    let mut cose_bytes = Vec::new();
    ciborium::into_writer(&cose_map, &mut cose_bytes).unwrap();

    let mut auth_data = Vec::new();
    auth_data.extend_from_slice(&sha256_bytes(rp_id.as_bytes()));
    auth_data.push(0x41); // UP (0x01) | AT (0x40)
    auth_data.extend_from_slice(&sign_count.to_be_bytes());
    auth_data.extend_from_slice(&[0u8; 16]); // AAGUID
    auth_data.extend_from_slice(&(credential_id.len() as u16).to_be_bytes());
    auth_data.extend_from_slice(credential_id);
    auth_data.extend_from_slice(&cose_bytes);

    let attestation = CborValue::Map(vec![
        (
            CborValue::Text("fmt".to_string()),
            CborValue::Text("none".to_string()),
        ),
        (
            CborValue::Text("attStmt".to_string()),
            CborValue::Map(vec![]),
        ),
        (
            CborValue::Text("authData".to_string()),
            CborValue::Bytes(auth_data),
        ),
    ]);
    let mut att_bytes = Vec::new();
    ciborium::into_writer(&attestation, &mut att_bytes).unwrap();
    URL_SAFE_NO_PAD.encode(att_bytes)
}

fn build_es256_assertion(
    rp_id: &str,
    client_data_json_raw: &[u8],
    signing_key: &SigningKey,
    sign_count: u32,
) -> (String, String) {
    let mut auth_data = Vec::new();
    auth_data.extend_from_slice(&sha256_bytes(rp_id.as_bytes()));
    auth_data.push(0x01); // UP
    auth_data.extend_from_slice(&sign_count.to_be_bytes());

    let client_hash = sha256_bytes(client_data_json_raw);
    let mut signed_payload = auth_data.clone();
    signed_payload.extend_from_slice(&client_hash);

    let sig: p256::ecdsa::DerSignature = signing_key.sign(&signed_payload);
    (
        URL_SAFE_NO_PAD.encode(auth_data),
        URL_SAFE_NO_PAD.encode(sig.as_bytes()),
    )
}

#[tokio::test]
async fn passkey_registration_assertion_and_clone_protection() {
    let repo = test_repo().await;
    let state = AuthState::new(repo, fast_test_auth_config(SignupPolicy::Open)).unwrap();
    let app = router(state);

    let (st, reg_hdr, _) = register_user(&app, "passkey@example.com", "PasskeyPass!12", None).await;
    assert_eq!(st, StatusCode::CREATED);
    let (cookie, _) = extract_session_cookie_from_response(&reg_hdr);

    // 1. Start passkey registration.
    let (st_start, _, start_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/register/start",
        None,
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_start, StatusCode::OK);
    let start: PasskeyRegisterStartResponse = serde_json::from_value(start_body).unwrap();
    assert_eq!(start.rp.id, "localhost");

    // 2. Build real P-256 passkey attestation and finish registration.
    let signing_key = SigningKey::random(&mut OsRng);
    let cred_id_bytes = b"cred-hardware-key-001";
    let client_data = json!({
        "type": "webauthn.create",
        "challenge": start.challenge,
        "origin": TEST_ORIGIN
    })
    .to_string();
    let att_obj = build_es256_attestation_object("localhost", cred_id_bytes, &signing_key, 1);

    let (st_fin, fin_hdr, fin_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/register/finish",
        Some(json!({
            "challenge_id": start.challenge_id,
            "label": "YubiKey 5",
            "client_data_json": URL_SAFE_NO_PAD.encode(client_data.as_bytes()),
            "attestation_object": att_obj
        })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_fin, StatusCode::CREATED);
    let registered: PasskeyRegisterFinishResponse = serde_json::from_value(fin_body).unwrap();
    assert_eq!(registered.label, "YubiKey 5");
    let (rotated_cookie, _) = extract_session_cookie_from_response(&fin_hdr);
    assert_ne!(rotated_cookie, cookie);

    // 3. Passwordless passkey login start -> finish with valid ECDSA signature & sign_count = 2.
    let (st_lstart, _, lstart_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/login/start",
        Some(json!({ "email": "passkey@example.com" })),
        vec![],
    )
    .await;
    assert_eq!(st_lstart, StatusCode::OK);
    let lstart: PasskeyLoginStartResponse = serde_json::from_value(lstart_body).unwrap();
    assert_eq!(
        lstart.allow_credentials,
        vec![registered.credential_id.clone()]
    );

    let login_client_data = json!({
        "type": "webauthn.get",
        "challenge": lstart.challenge,
        "origin": TEST_ORIGIN
    })
    .to_string();
    let (auth_data_b64, sig_b64) =
        build_es256_assertion("localhost", login_client_data.as_bytes(), &signing_key, 2);

    let (st_lfin, lfin_hdr, lfin_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/login/finish",
        Some(json!({
            "challenge_id": lstart.challenge_id,
            "credential_id": registered.credential_id,
            "client_data_json": URL_SAFE_NO_PAD.encode(login_client_data.as_bytes()),
            "authenticator_data": auth_data_b64,
            "signature": sig_b64
        })),
        vec![],
    )
    .await;
    assert_eq!(st_lfin, StatusCode::OK);
    let logged_in: AuthSessionResponse = serde_json::from_value(lfin_body).unwrap();
    assert_eq!(logged_in.user.email, "passkey@example.com");
    assert_eq!(logged_in.user.passkey_count, 1);
    let _ = extract_session_cookie_from_response(&lfin_hdr);

    // 4. Cloned authenticator detection: non-advancing sign_count (2 <= 2) must be rejected -> 401!
    let (_, _, lstart2_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/login/start",
        None,
        vec![],
    )
    .await;
    let lstart2: PasskeyLoginStartResponse = serde_json::from_value(lstart2_body).unwrap();
    let client_data2 = json!({
        "type": "webauthn.get",
        "challenge": lstart2.challenge,
        "origin": TEST_ORIGIN
    })
    .to_string();
    let (auth_data2, sig2) =
        build_es256_assertion("localhost", client_data2.as_bytes(), &signing_key, 2);

    let (st_clone, _, body_clone) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/login/finish",
        Some(json!({
            "challenge_id": lstart2.challenge_id,
            "credential_id": registered.credential_id,
            "client_data_json": URL_SAFE_NO_PAD.encode(client_data2.as_bytes()),
            "authenticator_data": auth_data2,
            "signature": sig2
        })),
        vec![],
    )
    .await;
    assert_eq!(st_clone, StatusCode::UNAUTHORIZED);
    assert_eq!(body_clone["code"], "sign_count_regression");
}

// ============================================================================
// 6. Mock OIDC Discovery + PKCE S256 + JWKS + State/Nonce Rejection
// ============================================================================

#[derive(Clone)]
struct MockOidcIdp {
    issuer: String,
    kid: String,
    signing_key: SigningKey,
    codes: Arc<Mutex<HashMap<String, MockAuthCode>>>,
}

#[derive(Clone)]
struct MockAuthCode {
    code_challenge: String,
    nonce: String,
    sub: String,
    email: String,
    email_verified: bool,
    name: String,
    client_id: String,
}

impl MockOidcIdp {
    fn sign_id_token(&self, claims: &Value) -> String {
        let header = json!({ "alg": "ES256", "typ": "JWT", "kid": self.kid });
        let h_b64 = URL_SAFE_NO_PAD.encode(header.to_string().as_bytes());
        let p_b64 = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
        let signing_input = format!("{h_b64}.{p_b64}");
        let sig: p256::ecdsa::Signature = self.signing_key.sign(signing_input.as_bytes());
        let s_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        format!("{signing_input}.{s_b64}")
    }

    fn jwk(&self) -> JwkKey {
        let point = self.signing_key.verifying_key().to_encoded_point(false);
        JwkKey {
            kty: "EC".to_string(),
            kid: Some(self.kid.clone()),
            alg: Some("ES256".to_string()),
            key_use: Some("sig".to_string()),
            n: None,
            e: None,
            crv: Some("P-256".to_string()),
            x: Some(URL_SAFE_NO_PAD.encode(point.x().unwrap())),
            y: Some(URL_SAFE_NO_PAD.encode(point.y().unwrap())),
        }
    }
}

async fn spawn_mock_oidc_server() -> (String, MockOidcIdp) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let issuer = format!("http://{addr}");
    let idp = MockOidcIdp {
        issuer: issuer.clone(),
        kid: "mock-es256-key-1".to_string(),
        signing_key: SigningKey::random(&mut OsRng),
        codes: Arc::new(Mutex::new(HashMap::new())),
    };

    let idp_router = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(|AxumState(idp): AxumState<MockOidcIdp>| async move {
                Json(DiscoveryDocument {
                    issuer: idp.issuer.clone(),
                    authorization_endpoint: format!("{}/authorize", idp.issuer),
                    token_endpoint: format!("{}/token", idp.issuer),
                    jwks_uri: format!("{}/jwks", idp.issuer),
                    userinfo_endpoint: None,
                })
            }),
        )
        .route(
            "/jwks",
            get(|AxumState(idp): AxumState<MockOidcIdp>| async move {
                Json(JwksDocument {
                    keys: vec![idp.jwk()],
                })
            }),
        )
        .route(
            "/token",
            post(
                |AxumState(idp): AxumState<MockOidcIdp>,
                 Form(params): Form<HashMap<String, String>>| async move {
                    let code = params.get("code").cloned().unwrap_or_default();
                    let verifier = params.get("code_verifier").cloned().unwrap_or_default();
                    let Some(entry) = idp.codes.lock().unwrap().remove(&code) else {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "error": "invalid_grant" })),
                        );
                    };
                    // Verify RFC 7636 PKCE S256 challenge!
                    if pkce_s256_challenge(&verifier) != entry.code_challenge {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "error": "pkce_mismatch" })),
                        );
                    }
                    let claims = json!({
                        "iss": idp.issuer,
                        "sub": entry.sub,
                        "aud": entry.client_id,
                        "exp": now_unix_secs() + 300,
                        "nonce": entry.nonce,
                        "email": entry.email,
                        "email_verified": entry.email_verified,
                        "name": entry.name
                    });
                    let id_token = idp.sign_id_token(&claims);
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "mock-access-token",
                            "token_type": "Bearer",
                            "id_token": id_token
                        })),
                    )
                },
            ),
        )
        .with_state(idp.clone());

    tokio::spawn(async move {
        axum::serve(listener, idp_router).await.unwrap();
    });
    (issuer, idp)
}

#[tokio::test]
async fn oidc_discovery_pkce_full_flow_and_state_nonce_rejection() {
    let (issuer, idp) = spawn_mock_oidc_server().await;
    let repo = test_repo().await;
    let mut cfg = fast_test_auth_config(SignupPolicy::Open);
    cfg.oidc = Some(OidcProviderConfig {
        slug: "mock-sso".to_string(),
        display_name: "Mock SSO".to_string(),
        issuer_url: issuer,
        client_id: "opending-client".to_string(),
        client_secret: Some("super-secret".to_string()),
        redirect_uri: format!("{TEST_ORIGIN}/api/v1/auth/oidc/callback"),
        scopes: vec![
            "openid".to_string(),
            "email".to_string(),
            "profile".to_string(),
        ],
    });
    let app = router(AuthState::new(repo.clone(), cfg).unwrap());

    // Providers lists OIDC enabled.
    let (st_p, _, p_body) =
        send_json(&app, Method::GET, "/api/v1/auth/providers", None, vec![]).await;
    assert_eq!(st_p, StatusCode::OK);
    let providers: AuthProvidersResponse = serde_json::from_value(p_body).unwrap();
    assert!(providers.oidc.enabled);
    assert_eq!(providers.oidc.provider.as_deref(), Some("mock-sso"));

    // 1. Start OIDC login -> 302 with PKCE S256 + state + nonce.
    let (st_login, hdr_login, _) =
        send_json(&app, Method::GET, "/api/v1/auth/oidc/login", None, vec![]).await;
    assert_eq!(st_login, StatusCode::FOUND);
    let loc = hdr_login.get(LOCATION).unwrap().to_str().unwrap();
    let auth_url = Url::parse(loc).unwrap();
    let q: HashMap<String, String> = auth_url.query_pairs().into_owned().collect();
    assert_eq!(
        q.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    let state_param = q.get("state").unwrap().clone();
    let nonce_param = q.get("nonce").unwrap().clone();
    let challenge_param = q.get("code_challenge").unwrap().clone();

    // Mock IdP authorizes code bound to PKCE challenge & nonce.
    idp.codes.lock().unwrap().insert(
        "auth-code-1".to_string(),
        MockAuthCode {
            code_challenge: challenge_param,
            nonce: nonce_param,
            sub: "oidc-sub-001".to_string(),
            email: "sso.user@example.com".to_string(),
            email_verified: true,
            name: "SSO User".to_string(),
            client_id: "opending-client".to_string(),
        },
    );

    // 2. Callback with wrong state is rejected (400), leaving valid state intact.
    let (st_bad_state, _, body_bad_state) = send_json(
        &app,
        Method::GET,
        "/api/v1/auth/oidc/callback?code=auth-code-1&state=forged-state",
        None,
        vec![],
    )
    .await;
    assert_eq!(st_bad_state, StatusCode::BAD_REQUEST);
    assert_eq!(body_bad_state["code"], "invalid_oidc_state");

    // 3. Valid callback completes PKCE exchange, verifies JWKS ES256 ID token, JIT provisions admin, sets cookie!
    let (st_cb, hdr_cb, body_cb) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/auth/oidc/callback?code=auth-code-1&state={state_param}"),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_cb, StatusCode::OK);
    let session: AuthSessionResponse = serde_json::from_value(body_cb).unwrap();
    assert_eq!(session.user.email, "sso.user@example.com");
    assert_eq!(session.user.display_name, "SSO User");
    assert_eq!(session.user.role, UserRole::Admin); // first user bootstrapped via OIDC
    let (cookie, _) = extract_session_cookie_from_response(&hdr_cb);

    let (st_me, _, _) = send_json(
        &app,
        Method::GET,
        "/api/v1/auth/me",
        None,
        vec![(COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}"))],
    )
    .await;
    assert_eq!(st_me, StatusCode::OK);

    // 4. Nonce mismatch in signed ID token is rejected -> 400 oidc_nonce_mismatch!
    let (_, hdr_login2, _) =
        send_json(&app, Method::GET, "/api/v1/auth/oidc/login", None, vec![]).await;
    let url2 = Url::parse(hdr_login2.get(LOCATION).unwrap().to_str().unwrap()).unwrap();
    let q2: HashMap<String, String> = url2.query_pairs().into_owned().collect();
    idp.codes.lock().unwrap().insert(
        "auth-code-bad-nonce".to_string(),
        MockAuthCode {
            code_challenge: q2.get("code_challenge").unwrap().clone(),
            nonce: "wrong-nonce-from-replay".to_string(),
            sub: "oidc-sub-002".to_string(),
            email: "other@example.com".to_string(),
            email_verified: true,
            name: "Other".to_string(),
            client_id: "opending-client".to_string(),
        },
    );
    let (st_nonce, _, body_nonce) = send_json(
        &app,
        Method::GET,
        &format!(
            "/api/v1/auth/oidc/callback?code=auth-code-bad-nonce&state={}",
            q2.get("state").unwrap()
        ),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_nonce, StatusCode::BAD_REQUEST);
    assert_eq!(body_nonce["code"], "oidc_nonce_mismatch");
}

// ============================================================================
// 7. Scoped PATs, Hashing, Scope Guards, forbid_hard_delete, Expiry & Revocation
// ============================================================================

#[tokio::test]
async fn pat_lifecycle_scopes_forbid_hard_delete_expiry_and_revocation() {
    let repo = test_repo().await;
    let state = AuthState::new(repo.clone(), fast_test_auth_config(SignupPolicy::Open)).unwrap();

    // Mount auth + tokens routes plus test endpoints using AuthContext and RequireScope middleware.
    let write_route = Router::new()
        .route(
            "/api/v1/test/write",
            post(|auth: AuthContext| async move {
                auth.require_scope(Scope::WriteTasks)?;
                Ok::<_, crate::auth::error::AuthError>(Json(json!({ "ok": true })))
            }),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            ScopeGuardState::new(state.clone(), Scope::WriteTasks),
            require_scope_middleware,
        ))
        .with_state(state.clone());

    let hard_delete_route = Router::new().route(
        "/api/v1/test/purge",
        delete(|auth: AuthContext| async move {
            auth.require_hard_delete()?;
            Ok::<_, crate::auth::error::AuthError>(StatusCode::NO_CONTENT)
        }),
    );

    let app = router(state.clone())
        .merge(write_route)
        .merge(hard_delete_route.with_state(state.clone()));

    let (st_reg, reg_hdr, _) = register_user(&app, "pat@example.com", "PatPass!12345", None).await;
    assert_eq!(st_reg, StatusCode::CREATED);
    let (cookie, _) = extract_session_cookie_from_response(&reg_hdr);

    // Create a read-only PAT.
    let (st_create, _, create_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "readonly-cli", "scopes": ["read"] })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_create, StatusCode::CREATED);
    let read_pat: CreatedTokenResponse = serde_json::from_value(create_body).unwrap();
    assert!(read_pat.token.starts_with(PAT_PREFIX));
    assert_eq!(read_pat.summary.scopes, vec!["read"]);

    // Verify DB stores ONLY SHA-256 hash and NEVER plaintext!
    let owner = repo
        .get_user_by_email("pat@example.com")
        .await
        .unwrap()
        .unwrap();
    let stored_pats = repo.list_pats(owner.id).await.unwrap();
    assert_eq!(stored_pats.len(), 1);
    assert_eq!(
        stored_pats[0].token_hash,
        sha256_hex(read_pat.token.as_bytes())
    );
    assert_ne!(stored_pats[0].token_hash, read_pat.token);

    // GET /api/v1/tokens returns metadata without plaintext or hash.
    let (st_list, _, list_body) = send_json(
        &app,
        Method::GET,
        "/api/v1/tokens",
        None,
        vec![(AUTHORIZATION.as_str(), format!("Bearer {}", read_pat.token))],
    )
    .await;
    assert_eq!(st_list, StatusCode::OK);
    assert!(!list_body.to_string().contains(&read_pat.token));
    assert!(!list_body.to_string().contains(&stored_pats[0].token_hash));
    let listed: ListTokensResponse = serde_json::from_value(list_body).unwrap();
    assert_eq!(listed.items.len(), 1);

    // Read-only PAT is rejected on WriteTasks route -> 403 Forbidden.
    let (st_wrong_scope, _, body_wrong_scope) = send_json(
        &app,
        Method::POST,
        "/api/v1/test/write",
        None,
        vec![(AUTHORIZATION.as_str(), format!("Bearer {}", read_pat.token))],
    )
    .await;
    assert_eq!(st_wrong_scope, StatusCode::FORBIDDEN);
    assert_eq!(body_wrong_scope["code"], "insufficient_scope");

    // Create an MCP agent PAT -> actor_type = Agent, forbid_hard_delete = true!
    let (st_mcp, _, mcp_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "claude-mcp", "scopes": ["mcp", "read", "write_tasks"] })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_mcp, StatusCode::CREATED);
    let mcp_pat: CreatedTokenResponse = serde_json::from_value(mcp_body).unwrap();

    // MCP PAT passes write_tasks route...
    let (st_mcp_write, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/test/write",
        None,
        vec![(AUTHORIZATION.as_str(), format!("Bearer {}", mcp_pat.token))],
    )
    .await;
    assert_eq!(st_mcp_write, StatusCode::OK);

    // ...reports Agent + forbid_hard_delete=true on /me...
    let (st_mcp_me, _, mcp_me_body) = send_json(
        &app,
        Method::GET,
        "/api/v1/auth/me",
        None,
        vec![(AUTHORIZATION.as_str(), format!("Bearer {}", mcp_pat.token))],
    )
    .await;
    assert_eq!(st_mcp_me, StatusCode::OK);
    let mcp_profile: UserProfileResponse = serde_json::from_value(mcp_me_body).unwrap();
    assert_eq!(mcp_profile.actor_type, ActorType::Agent);
    assert!(mcp_profile.forbid_hard_delete);

    // ...and is FORBIDDEN from hard deletes -> 403!
    let (st_mcp_purge, _, body_mcp_purge) = send_json(
        &app,
        Method::DELETE,
        "/api/v1/test/purge",
        None,
        vec![(AUTHORIZATION.as_str(), format!("Bearer {}", mcp_pat.token))],
    )
    .await;
    assert_eq!(st_mcp_purge, StatusCode::FORBIDDEN);
    assert_eq!(body_mcp_purge["code"], "hard_delete_forbidden");

    // Human session IS allowed to hard delete -> 204.
    let (st_human_purge, _, _) = send_json(
        &app,
        Method::DELETE,
        "/api/v1/test/purge",
        None,
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_human_purge, StatusCode::NO_CONTENT);

    // Immediate revocation: DELETE /api/v1/tokens/{id} -> 204, next call -> 401!
    let (st_del, _, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/tokens/{}", read_pat.summary.id),
        None,
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_del, StatusCode::NO_CONTENT);

    let (st_revoked, _, body_revoked) = send_json(
        &app,
        Method::GET,
        "/api/v1/auth/me",
        None,
        vec![(AUTHORIZATION.as_str(), format!("Bearer {}", read_pat.token))],
    )
    .await;
    assert_eq!(st_revoked, StatusCode::UNAUTHORIZED);
    assert_eq!(body_revoked["code"], "pat_revoked");

    // Expired PAT is rejected immediately -> 401 pat_expired!
    let expired_gen = generate_pat();
    let now = now_timestamp();
    repo.create_pat(&PersonalAccessToken {
        id: Uuid::now_v7(),
        user_id: owner.id,
        name: "expired".to_string(),
        token_prefix: expired_gen.prefix,
        token_hash: expired_gen.hash,
        scopes: vec!["read".to_string()],
        expires_at: Some(Timestamp::from_millis(now.as_millis() - 1_000)),
        revoked_at: None,
        last_used_at: None,
        created_at: Timestamp::from_millis(now.as_millis() - 10_000),
    })
    .await
    .unwrap();

    let (st_exp, _, body_exp) = send_json(
        &app,
        Method::GET,
        "/api/v1/auth/me",
        None,
        vec![(
            AUTHORIZATION.as_str(),
            format!("Bearer {}", expired_gen.plaintext),
        )],
    )
    .await;
    assert_eq!(st_exp, StatusCode::UNAUTHORIZED);
    assert_eq!(body_exp["code"], "pat_expired");

    // Non-admin member cannot mint admin PAT (403) and cannot revoke admin's PAT (404 IDOR check).
    let (st_m, m_hdr, _) = register_user(&app, "member@example.com", "MemberPass!123", None).await;
    assert_eq!(st_m, StatusCode::CREATED);
    let (member_cookie, _) = extract_session_cookie_from_response(&m_hdr);

    let (st_esc, _, body_esc) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "escalate", "scopes": ["admin"] })),
        vec![
            (
                COOKIE.as_str(),
                format!("{SESSION_COOKIE_NAME}={member_cookie}"),
            ),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_esc, StatusCode::FORBIDDEN);
    assert_eq!(body_esc["code"], "admin_role_required");

    let (st_idor, _, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/tokens/{}", mcp_pat.summary.id),
        None,
        vec![
            (
                COOKIE.as_str(),
                format!("{SESSION_COOKIE_NAME}={member_cookie}"),
            ),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_idor, StatusCode::NOT_FOUND);

    // Async last_used_at touch should have recorded usage on mcp_pat.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let refreshed_pats = repo.list_pats(owner.id).await.unwrap();
    let refreshed_mcp = refreshed_pats
        .iter()
        .find(|p| p.id == mcp_pat.summary.id)
        .unwrap();
    assert!(refreshed_mcp.last_used_at.is_some());
}

#[tokio::test]
async fn oidc_auto_links_verified_email_and_respects_closed_signup_policy() {
    let (issuer, idp) = spawn_mock_oidc_server().await;
    let repo = test_repo().await;
    let mut cfg = fast_test_auth_config(SignupPolicy::Closed);
    cfg.oidc = Some(OidcProviderConfig {
        slug: "corp-sso".to_string(),
        display_name: "Corp SSO".to_string(),
        issuer_url: issuer,
        client_id: "opending-client".to_string(),
        client_secret: None,
        redirect_uri: format!("{TEST_ORIGIN}/api/v1/auth/oidc/callback"),
        scopes: vec!["openid".to_string(), "email".to_string()],
    });
    let app = router(AuthState::new(repo.clone(), cfg).unwrap());

    // Bootstrap first local admin user.
    let (st, _, _) = register_user(&app, "existing@example.com", "AdminPass!1234", None).await;
    assert_eq!(st, StatusCode::CREATED);

    // 1. OIDC login with verified email matching existing user auto-links and succeeds!
    let (_, hdr1, _) = send_json(&app, Method::GET, "/api/v1/auth/oidc/login", None, vec![]).await;
    let q1: HashMap<String, String> = Url::parse(hdr1.get(LOCATION).unwrap().to_str().unwrap())
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    idp.codes.lock().unwrap().insert(
        "code-link".to_string(),
        MockAuthCode {
            code_challenge: q1["code_challenge"].clone(),
            nonce: q1["nonce"].clone(),
            sub: "corp-sub-existing".to_string(),
            email: "existing@example.com".to_string(),
            email_verified: true,
            name: "Existing Admin".to_string(),
            client_id: "opending-client".to_string(),
        },
    );
    let (st_link, _, body_link) = send_json(
        &app,
        Method::GET,
        &format!(
            "/api/v1/auth/oidc/callback?code=code-link&state={}",
            q1["state"]
        ),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_link, StatusCode::OK);
    let linked: AuthSessionResponse = serde_json::from_value(body_link).unwrap();
    assert_eq!(linked.user.email, "existing@example.com");
    assert_eq!(linked.user.role, UserRole::Admin);

    // 2. OIDC login for an unknown user under SignupPolicy::Closed -> 403 signup_disabled!
    let (_, hdr2, _) = send_json(&app, Method::GET, "/api/v1/auth/oidc/login", None, vec![]).await;
    let q2: HashMap<String, String> = Url::parse(hdr2.get(LOCATION).unwrap().to_str().unwrap())
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    idp.codes.lock().unwrap().insert(
        "code-new".to_string(),
        MockAuthCode {
            code_challenge: q2["code_challenge"].clone(),
            nonce: q2["nonce"].clone(),
            sub: "corp-sub-stranger".to_string(),
            email: "stranger@example.com".to_string(),
            email_verified: true,
            name: "Stranger".to_string(),
            client_id: "opending-client".to_string(),
        },
    );
    let (st_closed, _, body_closed) = send_json(
        &app,
        Method::GET,
        &format!(
            "/api/v1/auth/oidc/callback?code=code-new&state={}",
            q2["state"]
        ),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_closed, StatusCode::FORBIDDEN);
    assert_eq!(body_closed["code"], "signup_disabled");
}

#[test]
fn totp_supports_rfc6238_sha1_and_sha256_vectors() {
    // RFC 6238 Appendix B test vector for SHA1 ("12345678901234567890" -> Base32 GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ)
    let sha1_secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    let code_59 = compute_totp_code(sha1_secret, 59, TotpAlgorithm::Sha1, 8, 30).unwrap();
    assert_eq!(code_59, "94287082");

    // RFC 6238 Appendix B test vector for SHA256 ("12345678901234567890123456789012")
    let sha256_secret = data_encoding::BASE32_NOPAD.encode(b"12345678901234567890123456789012");
    let code_sha256 = compute_totp_code(&sha256_secret, 59, TotpAlgorithm::Sha256, 8, 30).unwrap();
    assert_eq!(code_sha256, "46119246");
}

async fn send_json_with_peer(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    headers: Vec<(&str, String)>,
    peer_ip: Option<IpAddr>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    let mut req = match body {
        Some(val) => builder
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(val.to_string()))
            .expect("request should build"),
        None => builder.body(Body::empty()).expect("request should build"),
    };
    if let Some(ip) = peer_ip {
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(ip, 45678)));
    }
    let resp = app.clone().oneshot(req).await.expect("oneshot failed");
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("body read failed");
    let json_val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, resp_headers, json_val)
}

#[tokio::test]
async fn rate_limiting_uses_peer_socket_and_rightmost_xff_and_throttles_passkey_login() {
    // 1. Default trust_proxy_headers=false: uses peer SocketAddr, ignores spoofed XFF.
    let repo = test_repo().await;
    let mut cfg = fast_test_auth_config(SignupPolicy::Open);
    cfg.trust_proxy_headers = false;
    cfg.rate_limit.max_ip_attempts = 2;
    cfg.rate_limit.max_account_attempts = 100;
    let app = router(AuthState::new(repo, cfg).unwrap());

    let peer_a: IpAddr = "198.51.100.10".parse().unwrap();
    let peer_b: IpAddr = "198.51.100.11".parse().unwrap();

    for i in 0..2 {
        let (st, _, _) = send_json_with_peer(
            &app,
            Method::POST,
            "/api/v1/auth/login",
            Some(json!({ "email": format!("nope{i}@example.com"), "password": "wrong-password" })),
            vec![("x-forwarded-for", format!("10.0.0.{i}"))],
            Some(peer_a),
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }

    // 3rd attempt from peer_a must hit 429 even with a different spoofed X-Forwarded-For!
    let (st_429, _, body_429) = send_json_with_peer(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({ "email": "another@example.com", "password": "wrong-password" })),
        vec![("x-forwarded-for", "10.0.0.99".to_string())],
        Some(peer_a),
    )
    .await;
    assert_eq!(st_429, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body_429["code"], "rate_limited");

    // Different peer IP is unaffected.
    let (st_peer_b, _, _) = send_json_with_peer(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({ "email": "another@example.com", "password": "wrong-password" })),
        vec![],
        Some(peer_b),
    )
    .await;
    assert_eq!(st_peer_b, StatusCode::UNAUTHORIZED);

    // passkey_login_finish is also throttled per peer IP even when trust_proxy_headers=false.
    let peer_c: IpAddr = "198.51.100.12".parse().unwrap();
    for _ in 0..2 {
        let (st, _, _) = send_json_with_peer(
            &app,
            Method::POST,
            "/api/v1/auth/passkeys/login/finish",
            Some(json!({
                "challenge_id": "missing",
                "credential_id": "missing",
                "client_data_json": "e30",
                "authenticator_data": "AA",
                "signature": "AA"
            })),
            vec![],
            Some(peer_c),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st_pk_429, _, _) = send_json_with_peer(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/login/finish",
        Some(json!({
            "challenge_id": "missing",
            "credential_id": "missing",
            "client_data_json": "e30",
            "authenticator_data": "AA",
            "signature": "AA"
        })),
        vec![],
        Some(peer_c),
    )
    .await;
    assert_eq!(st_pk_429, StatusCode::TOO_MANY_REQUESTS);

    // 2. trust_proxy_headers=true: uses RIGHTMOST valid X-Forwarded-For hop so leftmost spoofing fails.
    let repo2 = test_repo().await;
    let mut cfg2 = fast_test_auth_config(SignupPolicy::Open);
    cfg2.trust_proxy_headers = true;
    cfg2.rate_limit.max_ip_attempts = 2;
    cfg2.rate_limit.max_account_attempts = 100;
    let app2 = router(AuthState::new(repo2, cfg2).unwrap());

    for i in 0..2 {
        let (st, _, _) = send_json(
            &app2,
            Method::POST,
            "/api/v1/auth/login",
            Some(json!({ "email": format!("u{i}@example.com"), "password": "wrong-password" })),
            vec![("x-forwarded-for", format!("1.2.3.{i}, 203.0.113.77"))],
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }
    let (st_xff_429, _, _) = send_json(
        &app2,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({ "email": "u99@example.com", "password": "wrong-password" })),
        vec![("x-forwarded-for", "9.9.9.9, 203.0.113.77".to_string())],
    )
    .await;
    assert_eq!(st_xff_429, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn totp_setup_rejects_already_enabled_and_empty_totp_code_falls_back_to_recovery() {
    let repo = test_repo().await;
    let state = AuthState::new(repo, fast_test_auth_config(SignupPolicy::Open)).unwrap();
    let app = router(state);

    let (st, reg_hdr, _) = register_user(&app, "totp2@example.com", "TotpPass!1234", None).await;
    assert_eq!(st, StatusCode::CREATED);
    let (cookie1, _) = extract_session_cookie_from_response(&reg_hdr);

    let (st_setup, _, setup_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/totp/setup",
        None,
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie1}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_setup, StatusCode::OK);
    let setup: TotpSetupResponse = serde_json::from_value(setup_body).unwrap();

    let live_code =
        compute_totp_code(&setup.secret, now_unix_secs(), TotpAlgorithm::Sha1, 6, 30).unwrap();
    let (st_ver, ver_hdr, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/totp/verify",
        Some(json!({ "code": live_code })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie1}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_ver, StatusCode::OK);
    let (cookie2, _) = extract_session_cookie_from_response(&ver_hdr);

    // Calling totp/setup again while TOTP is already enabled MUST return 409 Conflict!
    let (st_conflict, _, body_conflict) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/totp/setup",
        None,
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie2}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_conflict, StatusCode::CONFLICT);
    assert_eq!(body_conflict["code"], "totp_already_enabled");

    // Empty/whitespace totp_code must fall back cleanly to recovery_code on login!
    let (st_rec, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({
            "email": "totp2@example.com",
            "password": "TotpPass!1234",
            "totp_code": "   ",
            "recovery_code": setup.recovery_codes[0]
        })),
        vec![],
    )
    .await;
    assert_eq!(st_rec, StatusCode::OK);
}

#[tokio::test]
async fn reserved_oidc_provider_slugs_are_rejected_after_normalization() {
    let server = ServerConfig::default();
    let repo = test_repo().await;

    for reserved in [
        "__opending_totp__",
        "__opending_passkey__",
        "  __OPENDING_TOTP__  ",
        "__OpenDing_Passkey__",
        "__OPENDING_future__",
    ] {
        let cfg = AuthConfig::from_lookup(&server, |k| match k {
            "OPENDING_OIDC_ISSUER_URL" => Some("https://idp.example.com".to_string()),
            "OPENDING_OIDC_CLIENT_ID" => Some("client-1".to_string()),
            "OPENDING_OIDC_PROVIDER" => Some(reserved.to_string()),
            _ => None,
        })
        .expect("from_lookup builds config");
        assert_eq!(
            cfg.oidc.as_ref().unwrap().slug,
            reserved.trim().to_ascii_lowercase()
        );
        let err = AuthState::new(repo.clone(), cfg).unwrap_err();
        assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);

        // Direct OidcService::new must also normalize and reject.
        let direct_err = OidcService::new(OidcProviderConfig {
            slug: reserved.to_string(),
            display_name: "Bad".to_string(),
            issuer_url: "https://idp.example.com".to_string(),
            client_id: "client-1".to_string(),
            client_secret: None,
            redirect_uri: format!("{TEST_ORIGIN}/api/v1/auth/oidc/callback"),
            scopes: vec!["openid".to_string()],
        })
        .unwrap_err();
        assert_eq!(direct_err.status_code(), StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn oidc_rejects_discovery_issuer_mismatch_and_jwk_alg_mismatch_with_matching_kid() {
    // 1. Discovery issuer mismatch (OIDC Discovery §4.3).
    let listener1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr1 = listener1.local_addr().unwrap();
    let configured_issuer = format!("http://{addr1}");
    let bad_idp = Router::new().route(
        "/.well-known/openid-configuration",
        get(|| async {
            Json(DiscoveryDocument {
                issuer: "https://evil-different-issuer.example".to_string(),
                authorization_endpoint: "https://evil.example/authorize".to_string(),
                token_endpoint: "https://evil.example/token".to_string(),
                jwks_uri: "https://evil.example/jwks".to_string(),
                userinfo_endpoint: None,
            })
        }),
    );
    tokio::spawn(async move {
        axum::serve(listener1, bad_idp).await.unwrap();
    });

    let repo = test_repo().await;
    let mut cfg = fast_test_auth_config(SignupPolicy::Open);
    cfg.oidc = Some(OidcProviderConfig {
        slug: "bad-issuer".to_string(),
        display_name: "Bad Issuer".to_string(),
        issuer_url: configured_issuer,
        client_id: "opending-client".to_string(),
        client_secret: None,
        redirect_uri: format!("{TEST_ORIGIN}/api/v1/auth/oidc/callback"),
        scopes: vec!["openid".to_string()],
    });
    let app = router(AuthState::new(repo, cfg).unwrap());
    let (st_iss, _, body_iss) =
        send_json(&app, Method::GET, "/api/v1/auth/oidc/login", None, vec![]).await;
    assert_eq!(st_iss, StatusCode::BAD_GATEWAY);
    assert_eq!(body_iss["code"], "oidc_issuer_mismatch");

    // 2. JWK alg mismatch even when kid matches (e.g., JWK advertises ES384 while JWT header says ES256).
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let issuer2 = format!("http://{addr2}");
    let idp2 = MockOidcIdp {
        issuer: issuer2.clone(),
        kid: "alg-mismatch-kid".to_string(),
        signing_key: SigningKey::random(&mut OsRng),
        codes: Arc::new(Mutex::new(HashMap::new())),
    };
    let alg_mismatch_router = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(|AxumState(idp): AxumState<MockOidcIdp>| async move {
                Json(DiscoveryDocument {
                    issuer: idp.issuer.clone(),
                    authorization_endpoint: format!("{}/authorize", idp.issuer),
                    token_endpoint: format!("{}/token", idp.issuer),
                    jwks_uri: format!("{}/jwks", idp.issuer),
                    userinfo_endpoint: None,
                })
            }),
        )
        .route(
            "/jwks",
            get(|AxumState(idp): AxumState<MockOidcIdp>| async move {
                let mut key = idp.jwk();
                key.alg = Some("ES384".to_string()); // mismatches JWT header alg="ES256"
                Json(JwksDocument { keys: vec![key] })
            }),
        )
        .route(
            "/token",
            post(
                |AxumState(idp): AxumState<MockOidcIdp>,
                 Form(params): Form<HashMap<String, String>>| async move {
                    let code = params.get("code").cloned().unwrap_or_default();
                    let entry = idp.codes.lock().unwrap().remove(&code).unwrap();
                    let claims = json!({
                        "iss": idp.issuer,
                        "sub": entry.sub,
                        "aud": entry.client_id,
                        "exp": now_unix_secs() + 300,
                        "nonce": entry.nonce,
                        "email": entry.email,
                        "email_verified": true,
                        "name": entry.name
                    });
                    (
                        StatusCode::OK,
                        Json(json!({ "id_token": idp.sign_id_token(&claims) })),
                    )
                },
            ),
        )
        .with_state(idp2.clone());
    tokio::spawn(async move {
        axum::serve(listener2, alg_mismatch_router).await.unwrap();
    });

    let repo2 = test_repo().await;
    let mut cfg2 = fast_test_auth_config(SignupPolicy::Open);
    cfg2.oidc = Some(OidcProviderConfig {
        slug: "alg-check".to_string(),
        display_name: "Alg Check".to_string(),
        issuer_url: issuer2,
        client_id: "opending-client".to_string(),
        client_secret: None,
        redirect_uri: format!("{TEST_ORIGIN}/api/v1/auth/oidc/callback"),
        scopes: vec!["openid".to_string()],
    });
    let app2 = router(AuthState::new(repo2, cfg2).unwrap());

    let (_, hdr, _) = send_json(&app2, Method::GET, "/api/v1/auth/oidc/login", None, vec![]).await;
    let q: HashMap<String, String> = Url::parse(hdr.get(LOCATION).unwrap().to_str().unwrap())
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    idp2.codes.lock().unwrap().insert(
        "code-alg".to_string(),
        MockAuthCode {
            code_challenge: q["code_challenge"].clone(),
            nonce: q["nonce"].clone(),
            sub: "sub-alg".to_string(),
            email: "alg@example.com".to_string(),
            email_verified: true,
            name: "Alg".to_string(),
            client_id: "opending-client".to_string(),
        },
    );
    let (st_alg, _, body_alg) = send_json(
        &app2,
        Method::GET,
        &format!(
            "/api/v1/auth/oidc/callback?code=code-alg&state={}",
            q["state"]
        ),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_alg, StatusCode::UNAUTHORIZED);
    assert_eq!(body_alg["code"], "oidc_unknown_kid");
}

// ============================================================================
// 8. QA Security Edge-Case Tests (JWT alg:none, OIDC Unverified Email,
//    Expired Sessions, TOTP & Recovery Edge Cases, Passkey & PAT Guards)
// ============================================================================

#[tokio::test]
async fn oidc_rejects_alg_none_hs256_tampered_sig_expired_wrong_aud_and_state_replay() {
    #[derive(Clone)]
    struct CustomTokenIdp {
        issuer: String,
        kid: String,
        signing_key: SigningKey,
        tokens: Arc<Mutex<HashMap<String, String>>>,
    }

    impl CustomTokenIdp {
        fn jwk(&self) -> JwkKey {
            let point = self.signing_key.verifying_key().to_encoded_point(false);
            JwkKey {
                kty: "EC".to_string(),
                kid: Some(self.kid.clone()),
                alg: Some("ES256".to_string()),
                key_use: Some("sig".to_string()),
                n: None,
                e: None,
                crv: Some("P-256".to_string()),
                x: Some(URL_SAFE_NO_PAD.encode(point.x().unwrap())),
                y: Some(URL_SAFE_NO_PAD.encode(point.y().unwrap())),
            }
        }

        fn sign_es256(&self, claims: &Value) -> String {
            let header = json!({ "alg": "ES256", "typ": "JWT", "kid": self.kid });
            let h = URL_SAFE_NO_PAD.encode(header.to_string().as_bytes());
            let p = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
            let input = format!("{h}.{p}");
            let sig: p256::ecdsa::Signature = self.signing_key.sign(input.as_bytes());
            format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes()))
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let issuer = format!("http://{addr}");
    let idp = CustomTokenIdp {
        issuer: issuer.clone(),
        kid: "edge-es256-1".to_string(),
        signing_key: SigningKey::random(&mut OsRng),
        tokens: Arc::new(Mutex::new(HashMap::new())),
    };

    let idp_router = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(|AxumState(idp): AxumState<CustomTokenIdp>| async move {
                Json(DiscoveryDocument {
                    issuer: idp.issuer.clone(),
                    authorization_endpoint: format!("{}/authorize", idp.issuer),
                    token_endpoint: format!("{}/token", idp.issuer),
                    jwks_uri: format!("{}/jwks", idp.issuer),
                    userinfo_endpoint: None,
                })
            }),
        )
        .route(
            "/jwks",
            get(|AxumState(idp): AxumState<CustomTokenIdp>| async move {
                Json(JwksDocument {
                    keys: vec![idp.jwk()],
                })
            }),
        )
        .route(
            "/token",
            post(
                |AxumState(idp): AxumState<CustomTokenIdp>,
                 Form(params): Form<HashMap<String, String>>| async move {
                    let code = params.get("code").cloned().unwrap_or_default();
                    let tok = idp.tokens.lock().unwrap().remove(&code).unwrap();
                    (StatusCode::OK, Json(json!({ "id_token": tok })))
                },
            ),
        )
        .with_state(idp.clone());

    tokio::spawn(async move {
        axum::serve(listener, idp_router).await.unwrap();
    });

    let repo = test_repo().await;
    let mut cfg = fast_test_auth_config(SignupPolicy::Open);
    cfg.oidc = Some(OidcProviderConfig {
        slug: "edge-sso".to_string(),
        display_name: "Edge SSO".to_string(),
        issuer_url: issuer.clone(),
        client_id: "opending-client".to_string(),
        client_secret: None,
        redirect_uri: format!("{TEST_ORIGIN}/api/v1/auth/oidc/callback"),
        scopes: vec!["openid".to_string(), "email".to_string()],
    });
    let app = router(AuthState::new(repo, cfg).unwrap());

    let start_flow = || async {
        let (_, hdr, _) =
            send_json(&app, Method::GET, "/api/v1/auth/oidc/login", None, vec![]).await;
        let q: HashMap<String, String> = Url::parse(hdr.get(LOCATION).unwrap().to_str().unwrap())
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        (q["state"].clone(), q["nonce"].clone())
    };

    // 1. JWT alg: "none" with empty signature -> 401 unsupported_jwt_alg.
    let (state1, nonce1) = start_flow().await;
    let alg_none_header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#.as_bytes());
    let alg_none_payload = URL_SAFE_NO_PAD.encode(
        json!({
            "iss": issuer,
            "sub": "forged-sub",
            "aud": "opending-client",
            "exp": now_unix_secs() + 300,
            "nonce": nonce1,
            "email": "attacker@example.com",
            "email_verified": true
        })
        .to_string()
        .as_bytes(),
    );
    idp.tokens.lock().unwrap().insert(
        "code-none".to_string(),
        format!("{alg_none_header}.{alg_none_payload}."),
    );
    let (st_none, _, body_none) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/auth/oidc/callback?code=code-none&state={state1}"),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_none, StatusCode::UNAUTHORIZED);
    assert_eq!(body_none["code"], "unsupported_jwt_alg");

    // 2. Replaying the consumed state1 -> 400 invalid_oidc_state.
    let (st_replay, _, body_replay) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/auth/oidc/callback?code=code-none&state={state1}"),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_replay, StatusCode::BAD_REQUEST);
    assert_eq!(body_replay["code"], "invalid_oidc_state");

    // 3. JWT alg: "HS256" (algorithm confusion attack) -> 401 unsupported_jwt_alg.
    let (state2, nonce2) = start_flow().await;
    let hs_header = URL_SAFE_NO_PAD.encode(
        json!({ "alg": "HS256", "typ": "JWT", "kid": idp.kid })
            .to_string()
            .as_bytes(),
    );
    let hs_payload = URL_SAFE_NO_PAD.encode(
        json!({
            "iss": issuer,
            "sub": "forged-hs",
            "aud": "opending-client",
            "exp": now_unix_secs() + 300,
            "nonce": nonce2
        })
        .to_string()
        .as_bytes(),
    );
    idp.tokens.lock().unwrap().insert(
        "code-hs256".to_string(),
        format!(
            "{hs_header}.{hs_payload}.{}",
            URL_SAFE_NO_PAD.encode(b"fake-hmac-sig")
        ),
    );
    let (st_hs, _, body_hs) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/auth/oidc/callback?code=code-hs256&state={state2}"),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_hs, StatusCode::UNAUTHORIZED);
    assert_eq!(body_hs["code"], "unsupported_jwt_alg");

    // 4. Tampered ES256 signature -> 401 invalid_id_token_signature.
    let (state3, nonce3) = start_flow().await;
    let valid_tok = idp.sign_es256(&json!({
        "iss": issuer,
        "sub": "tamper-sub",
        "aud": "opending-client",
        "exp": now_unix_secs() + 300,
        "nonce": nonce3
    }));
    let parts: Vec<&str> = valid_tok.split('.').collect();
    let mut bad_sig = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
    bad_sig[0] ^= 0xff;
    let tampered = format!(
        "{}.{}.{}",
        parts[0],
        parts[1],
        URL_SAFE_NO_PAD.encode(bad_sig)
    );
    idp.tokens
        .lock()
        .unwrap()
        .insert("code-tamper".to_string(), tampered);
    let (st_tamper, _, body_tamper) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/auth/oidc/callback?code=code-tamper&state={state3}"),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_tamper, StatusCode::UNAUTHORIZED);
    assert_eq!(body_tamper["code"], "invalid_id_token_signature");

    // 5. Expired ID token (beyond 60s clock skew) -> 401 oidc_token_expired.
    let (state4, nonce4) = start_flow().await;
    let expired_tok = idp.sign_es256(&json!({
        "iss": issuer,
        "sub": "expired-sub",
        "aud": "opending-client",
        "exp": now_unix_secs().saturating_sub(300),
        "nonce": nonce4
    }));
    idp.tokens
        .lock()
        .unwrap()
        .insert("code-exp".to_string(), expired_tok);
    let (st_exp, _, body_exp) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/auth/oidc/callback?code=code-exp&state={state4}"),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_exp, StatusCode::UNAUTHORIZED);
    assert_eq!(body_exp["code"], "oidc_token_expired");

    // 6. Wrong audience -> 401 oidc_audience_mismatch.
    let (state5, nonce5) = start_flow().await;
    let wrong_aud_tok = idp.sign_es256(&json!({
        "iss": issuer,
        "sub": "aud-sub",
        "aud": "different-client",
        "exp": now_unix_secs() + 300,
        "nonce": nonce5
    }));
    idp.tokens
        .lock()
        .unwrap()
        .insert("code-aud".to_string(), wrong_aud_tok);
    let (st_aud, _, body_aud) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/auth/oidc/callback?code=code-aud&state={state5}"),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_aud, StatusCode::UNAUTHORIZED);
    assert_eq!(body_aud["code"], "oidc_audience_mismatch");
}

#[tokio::test]
async fn oidc_does_not_auto_link_unverified_email_to_existing_account() {
    // 1. SignupPolicy::Open: unverified email matching existing user must NOT auto-link (409 Conflict).
    let (issuer1, idp1) = spawn_mock_oidc_server().await;
    let repo1 = test_repo().await;
    let mut cfg1 = fast_test_auth_config(SignupPolicy::Open);
    cfg1.oidc = Some(OidcProviderConfig {
        slug: "corp-sso".to_string(),
        display_name: "Corp SSO".to_string(),
        issuer_url: issuer1,
        client_id: "opending-client".to_string(),
        client_secret: None,
        redirect_uri: format!("{TEST_ORIGIN}/api/v1/auth/oidc/callback"),
        scopes: vec!["openid".to_string(), "email".to_string()],
    });
    let app1 = router(AuthState::new(repo1.clone(), cfg1).unwrap());

    let (st, _, _) = register_user(&app1, "victim@example.com", "VictimPass!123", None).await;
    assert_eq!(st, StatusCode::CREATED);
    let victim = repo1
        .get_user_by_email("victim@example.com")
        .await
        .unwrap()
        .unwrap();

    let (_, hdr1, _) = send_json(&app1, Method::GET, "/api/v1/auth/oidc/login", None, vec![]).await;
    let q1: HashMap<String, String> = Url::parse(hdr1.get(LOCATION).unwrap().to_str().unwrap())
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    idp1.codes.lock().unwrap().insert(
        "code-unverified-open".to_string(),
        MockAuthCode {
            code_challenge: q1["code_challenge"].clone(),
            nonce: q1["nonce"].clone(),
            sub: "attacker-sub-open".to_string(),
            email: "Victim@Example.COM".to_string(),
            email_verified: false,
            name: "Attacker".to_string(),
            client_id: "opending-client".to_string(),
        },
    );
    let (st_open, _, _) = send_json(
        &app1,
        Method::GET,
        &format!(
            "/api/v1/auth/oidc/callback?code=code-unverified-open&state={}",
            q1["state"]
        ),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_open, StatusCode::CONFLICT);
    assert!(
        repo1
            .list_oidc_identities(victim.id)
            .await
            .unwrap()
            .is_empty(),
        "unverified OIDC email must never auto-link to existing account"
    );
    assert!(
        repo1
            .get_oidc_identity("corp-sso", "attacker-sub-open")
            .await
            .unwrap()
            .is_none()
    );

    // 2. SignupPolicy::Closed: unverified email matching existing user is rejected with 403 and not linked.
    let (issuer2, idp2) = spawn_mock_oidc_server().await;
    let repo2 = test_repo().await;
    let mut cfg2 = fast_test_auth_config(SignupPolicy::Closed);
    cfg2.oidc = Some(OidcProviderConfig {
        slug: "corp-sso".to_string(),
        display_name: "Corp SSO".to_string(),
        issuer_url: issuer2,
        client_id: "opending-client".to_string(),
        client_secret: None,
        redirect_uri: format!("{TEST_ORIGIN}/api/v1/auth/oidc/callback"),
        scopes: vec!["openid".to_string(), "email".to_string()],
    });
    let app2 = router(AuthState::new(repo2.clone(), cfg2).unwrap());

    let (st2, _, _) = register_user(&app2, "victim@example.com", "VictimPass!123", None).await;
    assert_eq!(st2, StatusCode::CREATED);
    let victim2 = repo2
        .get_user_by_email("victim@example.com")
        .await
        .unwrap()
        .unwrap();

    let (_, hdr2, _) = send_json(&app2, Method::GET, "/api/v1/auth/oidc/login", None, vec![]).await;
    let q2: HashMap<String, String> = Url::parse(hdr2.get(LOCATION).unwrap().to_str().unwrap())
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    idp2.codes.lock().unwrap().insert(
        "code-unverified-closed".to_string(),
        MockAuthCode {
            code_challenge: q2["code_challenge"].clone(),
            nonce: q2["nonce"].clone(),
            sub: "attacker-sub-closed".to_string(),
            email: "victim@example.com".to_string(),
            email_verified: false,
            name: "Attacker".to_string(),
            client_id: "opending-client".to_string(),
        },
    );
    let (st_closed, _, body_closed) = send_json(
        &app2,
        Method::GET,
        &format!(
            "/api/v1/auth/oidc/callback?code=code-unverified-closed&state={}",
            q2["state"]
        ),
        None,
        vec![],
    )
    .await;
    assert_eq!(st_closed, StatusCode::FORBIDDEN);
    assert_eq!(body_closed["code"], "signup_disabled");
    assert!(
        repo2
            .list_oidc_identities(victim2.id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn expired_and_revoked_session_cookies_and_null_origin_are_rejected() {
    let repo = test_repo().await;
    let state = AuthState::new(repo.clone(), fast_test_auth_config(SignupPolicy::Open)).unwrap();
    let app = router(state);

    let (st, reg_hdr, _) =
        register_user(&app, "sessions@example.com", "SessionPass!123", None).await;
    assert_eq!(st, StatusCode::CREATED);
    let (valid_cookie, _) = extract_session_cookie_from_response(&reg_hdr);

    let user = repo
        .get_user_by_email("sessions@example.com")
        .await
        .unwrap()
        .unwrap();
    let now = now_timestamp();

    // Insert an expired session cookie.
    let expired_tok = generate_session_token();
    repo.create_session(&UserSession {
        id: Uuid::now_v7(),
        user_id: user.id,
        token_hash: expired_tok.hash,
        user_agent: None,
        ip_address: None,
        expires_at: Timestamp::from_millis(now.as_millis() - 1_000),
        revoked_at: None,
        last_used_at: Timestamp::from_millis(now.as_millis() - 5_000),
        created_at: Timestamp::from_millis(now.as_millis() - 10_000),
    })
    .await
    .unwrap();

    // GET /me with expired session -> 401 session_expired.
    let (st_exp_get, _, body_exp_get) = send_json(
        &app,
        Method::GET,
        "/api/v1/auth/me",
        None,
        vec![(
            COOKIE.as_str(),
            format!("{SESSION_COOKIE_NAME}={}", expired_tok.plaintext),
        )],
    )
    .await;
    assert_eq!(st_exp_get, StatusCode::UNAUTHORIZED);
    assert_eq!(body_exp_get["code"], "session_expired");

    // Mutating POST with expired session + valid Origin -> 401 session_expired.
    let (st_exp_post, _, body_exp_post) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "should-fail", "scopes": ["read"] })),
        vec![
            (
                COOKIE.as_str(),
                format!("{SESSION_COOKIE_NAME}={}", expired_tok.plaintext),
            ),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_exp_post, StatusCode::UNAUTHORIZED);
    assert_eq!(body_exp_post["code"], "session_expired");

    // Insert an explicitly revoked session cookie -> 401 session_revoked.
    let revoked_tok = generate_session_token();
    repo.create_session(&UserSession {
        id: Uuid::now_v7(),
        user_id: user.id,
        token_hash: revoked_tok.hash,
        user_agent: None,
        ip_address: None,
        expires_at: Timestamp::from_millis(now.as_millis() + 60_000),
        revoked_at: Some(Timestamp::from_millis(now.as_millis() - 500)),
        last_used_at: now,
        created_at: Timestamp::from_millis(now.as_millis() - 10_000),
    })
    .await
    .unwrap();
    let (st_rev, _, body_rev) = send_json(
        &app,
        Method::GET,
        "/api/v1/auth/me",
        None,
        vec![(
            COOKIE.as_str(),
            format!("{SESSION_COOKIE_NAME}={}", revoked_tok.plaintext),
        )],
    )
    .await;
    assert_eq!(st_rev, StatusCode::UNAUTHORIZED);
    assert_eq!(body_rev["code"], "session_revoked");

    // Sandboxed iframe CSRF: Origin: null on valid cookie POST -> 403 csrf_origin_invalid.
    let (st_null, _, body_null) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "null-origin", "scopes": ["read"] })),
        vec![
            (
                COOKIE.as_str(),
                format!("{SESSION_COOKIE_NAME}={valid_cookie}"),
            ),
            (ORIGIN.as_str(), "null".to_string()),
        ],
    )
    .await;
    assert_eq!(st_null, StatusCode::FORBIDDEN);
    assert_eq!(body_null["code"], "csrf_origin_invalid");
}

#[tokio::test]
async fn totp_blocks_pre_activation_recovery_wrong_login_code_and_normalized_replay() {
    let repo = test_repo().await;
    let state = AuthState::new(repo, fast_test_auth_config(SignupPolicy::Open)).unwrap();
    let app = router(state);

    let (st, reg_hdr, _) = register_user(&app, "totpedge@example.com", "TotpEdge!123", None).await;
    assert_eq!(st, StatusCode::CREATED);
    let (cookie1, _) = extract_session_cookie_from_response(&reg_hdr);

    let (st_setup, _, setup_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/totp/setup",
        None,
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie1}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_setup, StatusCode::OK);
    let setup: TotpSetupResponse = serde_json::from_value(setup_body).unwrap();

    // Recovery code MUST NOT activate TOTP before verifying possession of the TOTP secret.
    let (st_pre_rec, _, body_pre_rec) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/totp/verify",
        Some(json!({ "code": setup.recovery_codes[0] })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie1}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_pre_rec, StatusCode::UNAUTHORIZED);
    assert_eq!(body_pre_rec["code"], "invalid_totp_code");

    // Activate TOTP with valid live code.
    let now_s = now_unix_secs();
    let live_code = compute_totp_code(&setup.secret, now_s, TotpAlgorithm::Sha1, 6, 30).unwrap();
    let (st_ver, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/totp/verify",
        Some(json!({ "code": live_code })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie1}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_ver, StatusCode::OK);

    // Pick a 6-digit code guaranteed not to match current or adjacent (+/-1) steps.
    let mut wrong_code = "000000".to_string();
    for candidate in 0u32..100 {
        let formatted = format!("{candidate:06}");
        if verify_totp_code(
            &setup.secret,
            &formatted,
            now_s,
            TotpAlgorithm::Sha1,
            6,
            30,
            1,
        )
        .unwrap()
        .is_none()
        {
            wrong_code = formatted;
            break;
        }
    }

    // Wrong TOTP code during login -> 401 invalid_mfa_code.
    let (st_wrong, _, body_wrong) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({
            "email": "totpedge@example.com",
            "password": "TotpEdge!123",
            "totp_code": wrong_code
        })),
        vec![],
    )
    .await;
    assert_eq!(st_wrong, StatusCode::UNAUTHORIZED);
    assert_eq!(body_wrong["code"], "invalid_mfa_code");

    // Recovery code works once, and replaying in lowercase/no-hyphen normalized form fails!
    let rec = setup.recovery_codes[0].clone();
    let (st_rec_ok, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({
            "email": "totpedge@example.com",
            "password": "TotpEdge!123",
            "recovery_code": rec
        })),
        vec![],
    )
    .await;
    assert_eq!(st_rec_ok, StatusCode::OK);

    let normalized_replay = rec.replace('-', "").to_ascii_lowercase();
    let (st_norm_replay, _, body_norm_replay) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/login",
        Some(json!({
            "email": "totpedge@example.com",
            "password": "TotpEdge!123",
            "recovery_code": normalized_replay
        })),
        vec![],
    )
    .await;
    assert_eq!(st_norm_replay, StatusCode::UNAUTHORIZED);
    assert_eq!(body_norm_replay["code"], "invalid_mfa_code");
}

#[tokio::test]
async fn passkey_rejects_challenge_replay_wrong_origin_and_invalid_signature() {
    let repo = test_repo().await;
    let state = AuthState::new(repo, fast_test_auth_config(SignupPolicy::Open)).unwrap();
    let app = router(state);

    let (st, reg_hdr, _) = register_user(&app, "pkedge@example.com", "PasskeyEdge!12", None).await;
    assert_eq!(st, StatusCode::CREATED);
    let (cookie, _) = extract_session_cookie_from_response(&reg_hdr);

    // Register a passkey.
    let (_, _, start_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/register/start",
        None,
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    let start: PasskeyRegisterStartResponse = serde_json::from_value(start_body).unwrap();
    let signing_key = SigningKey::random(&mut OsRng);
    let client_data = json!({
        "type": "webauthn.create",
        "challenge": start.challenge,
        "origin": TEST_ORIGIN
    })
    .to_string();
    let att_obj = build_es256_attestation_object("localhost", b"cred-edge-001", &signing_key, 1);
    let (st_fin, _, fin_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/register/finish",
        Some(json!({
            "challenge_id": start.challenge_id,
            "label": "Edge Key",
            "client_data_json": URL_SAFE_NO_PAD.encode(client_data.as_bytes()),
            "attestation_object": att_obj
        })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_fin, StatusCode::CREATED);
    let registered: PasskeyRegisterFinishResponse = serde_json::from_value(fin_body).unwrap();

    // 1. Complete valid login, then replay the same challenge_id -> 400 invalid_passkey_challenge.
    let (_, _, ls1_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/login/start",
        Some(json!({ "email": "pkedge@example.com" })),
        vec![],
    )
    .await;
    let ls1: PasskeyLoginStartResponse = serde_json::from_value(ls1_body).unwrap();
    let cd1 = json!({
        "type": "webauthn.get",
        "challenge": ls1.challenge,
        "origin": TEST_ORIGIN
    })
    .to_string();
    let (ad1, sig1) = build_es256_assertion("localhost", cd1.as_bytes(), &signing_key, 2);
    let login_payload = json!({
        "challenge_id": ls1.challenge_id,
        "credential_id": registered.credential_id,
        "client_data_json": URL_SAFE_NO_PAD.encode(cd1.as_bytes()),
        "authenticator_data": ad1,
        "signature": sig1
    });
    let (st_ok, _, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/login/finish",
        Some(login_payload.clone()),
        vec![],
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK);

    let (st_replay, _, body_replay) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/login/finish",
        Some(login_payload),
        vec![],
    )
    .await;
    assert_eq!(st_replay, StatusCode::BAD_REQUEST);
    assert_eq!(body_replay["code"], "invalid_passkey_challenge");

    // 2. Wrong origin in clientDataJSON -> 403 origin_mismatch.
    let (_, _, ls2_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/login/start",
        None,
        vec![],
    )
    .await;
    let ls2: PasskeyLoginStartResponse = serde_json::from_value(ls2_body).unwrap();
    let bad_origin_cd = json!({
        "type": "webauthn.get",
        "challenge": ls2.challenge,
        "origin": "https://phishing.example"
    })
    .to_string();
    let (ad2, sig2) = build_es256_assertion("localhost", bad_origin_cd.as_bytes(), &signing_key, 3);
    let (st_orig, _, body_orig) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/login/finish",
        Some(json!({
            "challenge_id": ls2.challenge_id,
            "credential_id": registered.credential_id,
            "client_data_json": URL_SAFE_NO_PAD.encode(bad_origin_cd.as_bytes()),
            "authenticator_data": ad2,
            "signature": sig2
        })),
        vec![],
    )
    .await;
    assert_eq!(st_orig, StatusCode::FORBIDDEN);
    assert_eq!(body_orig["code"], "origin_mismatch");

    // 3. Assertion signed by a different key -> 401 invalid_signature.
    let (_, _, ls3_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/login/start",
        None,
        vec![],
    )
    .await;
    let ls3: PasskeyLoginStartResponse = serde_json::from_value(ls3_body).unwrap();
    let cd3 = json!({
        "type": "webauthn.get",
        "challenge": ls3.challenge,
        "origin": TEST_ORIGIN
    })
    .to_string();
    let wrong_key = SigningKey::random(&mut OsRng);
    let (ad3, sig3) = build_es256_assertion("localhost", cd3.as_bytes(), &wrong_key, 4);
    let (st_sig, _, body_sig) = send_json(
        &app,
        Method::POST,
        "/api/v1/auth/passkeys/login/finish",
        Some(json!({
            "challenge_id": ls3.challenge_id,
            "credential_id": registered.credential_id,
            "client_data_json": URL_SAFE_NO_PAD.encode(cd3.as_bytes()),
            "authenticator_data": ad3,
            "signature": sig3
        })),
        vec![],
    )
    .await;
    assert_eq!(st_sig, StatusCode::UNAUTHORIZED);
    assert_eq!(body_sig["code"], "invalid_signature");
}

#[tokio::test]
async fn pat_rejects_scope_escalation_non_admin_creation_and_past_expiry() {
    let repo = test_repo().await;
    let state = AuthState::new(repo, fast_test_auth_config(SignupPolicy::Open)).unwrap();
    let app = router(state);

    let (st, reg_hdr, _) = register_user(&app, "patedge@example.com", "PatEdge!1234", None).await;
    assert_eq!(st, StatusCode::CREATED);
    let (cookie, _) = extract_session_cookie_from_response(&reg_hdr);

    // Past expires_at -> 400 invalid_expires_at.
    let (st_past, _, body_past) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({
            "name": "expired-on-birth",
            "scopes": ["read"],
            "expires_at": now_timestamp().as_millis() - 1_000
        })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    assert_eq!(st_past, StatusCode::BAD_REQUEST);
    assert_eq!(body_past["code"], "invalid_expires_at");

    // Read-only PAT cannot create new tokens -> 403 session_or_admin_required.
    let (_, _, read_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "ro", "scopes": ["read"] })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    let ro_pat: CreatedTokenResponse = serde_json::from_value(read_body).unwrap();
    let (st_ro_mint, _, body_ro_mint) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "nested", "scopes": ["read"] })),
        vec![(AUTHORIZATION.as_str(), format!("Bearer {}", ro_pat.token))],
    )
    .await;
    assert_eq!(st_ro_mint, StatusCode::FORBIDDEN);
    assert_eq!(body_ro_mint["code"], "session_or_admin_required");

    // Admin PAT without 'mcp' cannot mint an 'mcp' PAT -> 403 scope_escalation_forbidden.
    let (_, _, admin_body) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "admin-only", "scopes": ["admin"] })),
        vec![
            (COOKIE.as_str(), format!("{SESSION_COOKIE_NAME}={cookie}")),
            (ORIGIN.as_str(), TEST_ORIGIN.to_string()),
        ],
    )
    .await;
    let admin_pat: CreatedTokenResponse = serde_json::from_value(admin_body).unwrap();
    let (st_esc, _, body_esc) = send_json(
        &app,
        Method::POST,
        "/api/v1/tokens",
        Some(json!({ "name": "mint-mcp", "scopes": ["mcp"] })),
        vec![(
            AUTHORIZATION.as_str(),
            format!("Bearer {}", admin_pat.token),
        )],
    )
    .await;
    assert_eq!(st_esc, StatusCode::FORBIDDEN);
    assert_eq!(body_esc["code"], "scope_escalation_forbidden");
}
