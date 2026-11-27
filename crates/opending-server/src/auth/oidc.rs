//! OpenID Connect (OIDC) Discovery + Authorization Code Flow with PKCE (S256)
//! and JWKS ID-token signature verification (RS256 & ES256).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p256::ecdsa::signature::Verifier as _;
use rsa::BigUint;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tokio::sync::RwLock;
use url::Url;

use crate::auth::crypto::{
    constant_time_str_eq, generate_random_token, now_unix_secs, sha256_bytes,
};
use crate::auth::error::AuthError;

/// Default TTL for ephemeral OIDC PKCE/state/nonce entries (10 minutes).
pub const DEFAULT_OIDC_STATE_TTL_SECS: u64 = 600;
/// Maximum number of concurrent in-flight OIDC login states (bounded memory).
pub const MAX_OIDC_STATES: usize = 2_048;
/// Clock skew tolerance for ID token `exp` validation (60 seconds).
pub const OIDC_CLOCK_SKEW_SECS: u64 = 60;

/// Configuration for an external OIDC SSO provider (secret redacted in `Debug`).
#[derive(Clone, PartialEq, Eq)]
pub struct OidcProviderConfig {
    /// Provider slug stored in `oidc_identities.provider` (must not start with `__opending_`).
    pub slug: String,
    /// Human-readable provider display name shown on login UI.
    pub display_name: String,
    /// OIDC Issuer URL (discovery fetched from `<issuer_url>/.well-known/openid-configuration`).
    pub issuer_url: String,
    /// Registered OAuth2/OIDC client ID.
    pub client_id: String,
    /// Optional OAuth2/OIDC client secret for confidential clients.
    pub client_secret: Option<String>,
    /// Callback redirect URI registered with the IdP.
    pub redirect_uri: String,
    /// OAuth2/OIDC scopes requested during authorization.
    pub scopes: Vec<String>,
}

impl fmt::Debug for OidcProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcProviderConfig")
            .field("slug", &self.slug)
            .field("display_name", &self.display_name)
            .field("issuer_url", &self.issuer_url)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("redirect_uri", &self.redirect_uri)
            .field("scopes", &self.scopes)
            .finish()
    }
}

/// Subset of the `.well-known/openid-configuration` discovery document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryDocument {
    /// Expected `iss` claim value.
    pub issuer: String,
    /// OAuth2 authorization endpoint URL.
    pub authorization_endpoint: String,
    /// OAuth2 token endpoint URL.
    pub token_endpoint: String,
    /// JSON Web Key Set URL for ID token signature verification.
    pub jwks_uri: String,
    /// Optional userinfo endpoint URL.
    #[serde(default)]
    pub userinfo_endpoint: Option<String>,
}

/// JSON Web Key Set response returned by `jwks_uri`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JwksDocument {
    /// Published verification keys.
    pub keys: Vec<JwkKey>,
}

/// Individual JSON Web Key (RSA or EC P-256).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JwkKey {
    /// Key type (`RSA` or `EC`).
    pub kty: String,
    /// Optional key ID (`kid`).
    #[serde(default)]
    pub kid: Option<String>,
    /// Optional algorithm (`RS256` or `ES256`).
    #[serde(default)]
    pub alg: Option<String>,
    /// Optional public key use (`sig`).
    #[serde(rename = "use", default)]
    pub key_use: Option<String>,
    /// RSA modulus (`n`, base64url).
    #[serde(default)]
    pub n: Option<String>,
    /// RSA exponent (`e`, base64url).
    #[serde(default)]
    pub e: Option<String>,
    /// EC curve (`P-256`).
    #[serde(default)]
    pub crv: Option<String>,
    /// EC X coordinate (`x`, base64url).
    #[serde(default)]
    pub x: Option<String>,
    /// EC Y coordinate (`y`, base64url).
    #[serde(default)]
    pub y: Option<String>,
}

/// Verified claims extracted from an OIDC ID token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedOidcClaims {
    /// Provider slug.
    pub provider: String,
    /// Provider-scoped unique subject (`sub`).
    pub subject: String,
    /// Optional email claim.
    pub email: Option<String>,
    /// Whether the provider asserts the email address is verified.
    pub email_verified: bool,
    /// Optional display name (`name`).
    pub name: Option<String>,
    /// Optional preferred username (`preferred_username`).
    pub preferred_username: Option<String>,
}

/// Output of initiating an OIDC PKCE login flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcLoginRedirect {
    /// Full authorization endpoint URL including PKCE S256 challenge, state, and nonce.
    pub authorization_url: String,
    /// Ephemeral CSRF state token.
    pub state: String,
}

#[derive(Clone)]
struct PendingOidcState {
    nonce: String,
    code_verifier: String,
    expires_at: Instant,
}

impl fmt::Debug for PendingOidcState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingOidcState")
            .field("nonce", &"[REDACTED]")
            .field("code_verifier", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Debug, Clone)]
struct OidcStateStore {
    ttl: Duration,
    max_entries: usize,
    entries: Arc<Mutex<HashMap<String, PendingOidcState>>>,
}

impl OidcStateStore {
    fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            ttl,
            max_entries: max_entries.max(1),
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn insert(&self, state: String, nonce: String, code_verifier: String) {
        let now = Instant::now();
        let entry = PendingOidcState {
            nonce,
            code_verifier,
            expires_at: now + self.ttl,
        };
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.len() >= self.max_entries {
            guard.retain(|_, v| v.expires_at > now);
            if guard.len() >= self.max_entries
                && let Some(oldest) = guard
                    .iter()
                    .min_by_key(|(_, v)| v.expires_at)
                    .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            }
        }
        guard.insert(state, entry);
    }

    fn take(&self, state: &str) -> Result<PendingOidcState, AuthError> {
        let now = Instant::now();
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = guard.remove(state) else {
            return Err(AuthError::bad_request(
                "invalid_oidc_state",
                "OIDC state parameter is invalid, expired, or already used",
            ));
        };
        if entry.expires_at <= now {
            return Err(AuthError::bad_request(
                "expired_oidc_state",
                "OIDC login state has expired",
            ));
        }
        Ok(entry)
    }
}

/// Runtime OIDC client handling Discovery, PKCE state storage, token exchange, and JWKS verification.
#[derive(Debug, Clone)]
pub struct OidcService {
    config: OidcProviderConfig,
    http: reqwest::Client,
    discovery_cache: Arc<RwLock<Option<DiscoveryDocument>>>,
    jwks_cache: Arc<RwLock<Option<JwksDocument>>>,
    states: OidcStateStore,
}

impl OidcService {
    /// Creates a new [`OidcService`] from validated [`OidcProviderConfig`].
    pub fn new(mut config: OidcProviderConfig) -> Result<Self, AuthError> {
        config.slug = config.slug.trim().to_ascii_lowercase();
        if config.slug.is_empty() || config.slug.starts_with("__opending_") {
            return Err(AuthError::bad_request(
                "invalid_oidc_config",
                "OIDC provider slug is invalid or uses a reserved prefix",
            ));
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|err| {
                AuthError::Internal(format!("failed to build OIDC HTTP client: {err}"))
            })?;
        Ok(Self {
            config,
            http,
            discovery_cache: Arc::new(RwLock::new(None)),
            jwks_cache: Arc::new(RwLock::new(None)),
            states: OidcStateStore::new(
                Duration::from_secs(DEFAULT_OIDC_STATE_TTL_SECS),
                MAX_OIDC_STATES,
            ),
        })
    }

    /// Returns the configured OIDC provider settings.
    #[must_use]
    pub fn config(&self) -> &OidcProviderConfig {
        &self.config
    }

    /// Fetches (and caches) the provider's `.well-known/openid-configuration` discovery document.
    pub async fn discovery(&self) -> Result<DiscoveryDocument, AuthError> {
        if let Some(cached) = self.discovery_cache.read().await.clone() {
            return Ok(cached);
        }

        let discovery_url = format!(
            "{}/.well-known/openid-configuration",
            self.config.issuer_url.trim_end_matches('/')
        );
        let resp = self.http.get(&discovery_url).send().await.map_err(|err| {
            AuthError::bad_gateway(
                "oidc_discovery_failed",
                format!("failed to fetch OIDC discovery document: {err}"),
            )
        })?;
        if !resp.status().is_success() {
            return Err(AuthError::bad_gateway(
                "oidc_discovery_failed",
                format!("OIDC discovery endpoint returned HTTP {}", resp.status()),
            ));
        }

        let doc: DiscoveryDocument = resp.json().await.map_err(|err| {
            AuthError::bad_gateway(
                "oidc_discovery_invalid",
                format!("invalid OIDC discovery JSON: {err}"),
            )
        })?;

        if doc.issuer.trim_end_matches('/') != self.config.issuer_url.trim_end_matches('/') {
            return Err(AuthError::bad_gateway(
                "oidc_issuer_mismatch",
                "OIDC discovery document issuer does not match configured issuer_url",
            ));
        }

        *self.discovery_cache.write().await = Some(doc.clone());
        Ok(doc)
    }

    async fn fetch_jwks(
        &self,
        jwks_uri: &str,
        force_refresh: bool,
    ) -> Result<JwksDocument, AuthError> {
        if !force_refresh && let Some(cached) = self.jwks_cache.read().await.clone() {
            return Ok(cached);
        }

        let resp = self.http.get(jwks_uri).send().await.map_err(|err| {
            AuthError::bad_gateway(
                "oidc_jwks_failed",
                format!("failed to fetch OIDC JWKS: {err}"),
            )
        })?;
        if !resp.status().is_success() {
            return Err(AuthError::bad_gateway(
                "oidc_jwks_failed",
                format!("OIDC JWKS endpoint returned HTTP {}", resp.status()),
            ));
        }
        let jwks: JwksDocument = resp.json().await.map_err(|err| {
            AuthError::bad_gateway(
                "oidc_jwks_invalid",
                format!("invalid OIDC JWKS JSON: {err}"),
            )
        })?;
        *self.jwks_cache.write().await = Some(jwks.clone());
        Ok(jwks)
    }

    /// Generates PKCE (`S256`) + `state` + `nonce`, stores ephemeral state, and builds the
    /// provider authorization redirect URL.
    pub async fn start_login(&self) -> Result<OidcLoginRedirect, AuthError> {
        let discovery = self.discovery().await?;
        let state = generate_random_token(32);
        let nonce = generate_random_token(32);
        let code_verifier = generate_random_token(32);
        let code_challenge = pkce_s256_challenge(&code_verifier);

        self.states
            .insert(state.clone(), nonce.clone(), code_verifier);

        let scope = if self.config.scopes.is_empty() {
            "openid email profile".to_string()
        } else {
            self.config.scopes.join(" ")
        };

        let mut url = Url::parse(&discovery.authorization_endpoint).map_err(|err| {
            AuthError::bad_gateway(
                "oidc_discovery_invalid",
                format!("invalid authorization_endpoint URL: {err}"),
            )
        })?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.config.client_id)
            .append_pair("redirect_uri", &self.config.redirect_uri)
            .append_pair("scope", &scope)
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge", &code_challenge)
            .append_pair("code_challenge_method", "S256");

        Ok(OidcLoginRedirect {
            authorization_url: url.to_string(),
            state,
        })
    }

    /// Validates `state`, exchanges `code` with PKCE `code_verifier`, verifies ID token signature
    /// against JWKS and validates `iss`, `aud`, `exp`, and `nonce`.
    pub async fn complete_callback(
        &self,
        code: &str,
        state: &str,
    ) -> Result<VerifiedOidcClaims, AuthError> {
        if code.trim().is_empty() {
            return Err(AuthError::bad_request(
                "missing_oidc_code",
                "authorization code is required",
            ));
        }
        let pending = self.states.take(state)?;
        let discovery = self.discovery().await?;

        let mut form_params = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code.to_string()),
            ("redirect_uri", self.config.redirect_uri.clone()),
            ("client_id", self.config.client_id.clone()),
            ("code_verifier", pending.code_verifier),
        ];
        if let Some(secret) = &self.config.client_secret {
            form_params.push(("client_secret", secret.clone()));
        }

        let token_resp = self
            .http
            .post(&discovery.token_endpoint)
            .form(&form_params)
            .send()
            .await
            .map_err(|err| {
                AuthError::bad_gateway(
                    "oidc_token_exchange_failed",
                    format!("failed to call OIDC token endpoint: {err}"),
                )
            })?;
        if !token_resp.status().is_success() {
            return Err(AuthError::bad_gateway(
                "oidc_token_exchange_failed",
                format!("OIDC token endpoint returned HTTP {}", token_resp.status()),
            ));
        }

        let token_body: TokenEndpointResponse = token_resp.json().await.map_err(|err| {
            AuthError::bad_gateway(
                "oidc_token_response_invalid",
                format!("invalid OIDC token response JSON: {err}"),
            )
        })?;
        let id_token = token_body.id_token.ok_or_else(|| {
            AuthError::bad_gateway(
                "oidc_missing_id_token",
                "OIDC token response did not include an id_token",
            )
        })?;

        self.verify_id_token(&id_token, &discovery, &pending.nonce)
            .await
    }

    async fn verify_id_token(
        &self,
        id_token: &str,
        discovery: &DiscoveryDocument,
        expected_nonce: &str,
    ) -> Result<VerifiedOidcClaims, AuthError> {
        let parts: Vec<&str> = id_token.split('.').collect();
        if parts.len() != 3 {
            return Err(AuthError::unauthorized(
                "invalid_id_token",
                "ID token is not a valid compact JWS",
            ));
        }
        let (header_b64, payload_b64, sig_b64) = (parts[0], parts[1], parts[2]);
        let header_bytes = decode_jwt_b64(header_b64, "header")?;
        let payload_bytes = decode_jwt_b64(payload_b64, "payload")?;
        let sig_bytes = decode_jwt_b64(sig_b64, "signature")?;

        let header: JwtHeader = serde_json::from_slice(&header_bytes).map_err(|err| {
            AuthError::unauthorized("invalid_id_token", format!("malformed JWT header: {err}"))
        })?;
        if header.alg != "RS256" && header.alg != "ES256" {
            return Err(AuthError::unauthorized(
                "unsupported_jwt_alg",
                format!(
                    "unsupported or insecure ID token algorithm '{}'",
                    header.alg
                ),
            ));
        }

        let jwks = self.fetch_jwks(&discovery.jwks_uri, false).await?;
        let key = match select_jwk(&jwks, header.kid.as_deref(), &header.alg) {
            Some(k) => k.clone(),
            None => {
                // Key rotation fallback: refresh JWKS once before rejecting.
                let refreshed = self.fetch_jwks(&discovery.jwks_uri, true).await?;
                select_jwk(&refreshed, header.kid.as_deref(), &header.alg)
                    .cloned()
                    .ok_or_else(|| {
                        AuthError::unauthorized(
                            "oidc_unknown_kid",
                            "no matching verification key found in OIDC JWKS",
                        )
                    })?
            }
        };

        let signing_input = format!("{header_b64}.{payload_b64}");
        verify_jwt_signature(&header.alg, &key, signing_input.as_bytes(), &sig_bytes)?;

        let claims: IdTokenClaims = serde_json::from_slice(&payload_bytes).map_err(|err| {
            AuthError::unauthorized("invalid_id_token", format!("malformed JWT claims: {err}"))
        })?;

        if claims.iss.trim_end_matches('/') != discovery.issuer.trim_end_matches('/') {
            return Err(AuthError::unauthorized(
                "oidc_issuer_mismatch",
                "ID token issuer does not match OIDC discovery issuer",
            ));
        }
        if !claims.aud.contains(&self.config.client_id) {
            return Err(AuthError::unauthorized(
                "oidc_audience_mismatch",
                "ID token audience does not include configured client_id",
            ));
        }

        let now = now_unix_secs();
        if claims.exp.saturating_add(OIDC_CLOCK_SKEW_SECS) < now {
            return Err(AuthError::unauthorized(
                "oidc_token_expired",
                "ID token has expired",
            ));
        }

        let token_nonce = claims.nonce.as_deref().ok_or_else(|| {
            AuthError::bad_request(
                "oidc_nonce_missing",
                "ID token is missing required nonce claim",
            )
        })?;
        if !constant_time_str_eq(token_nonce, expected_nonce) {
            return Err(AuthError::bad_request(
                "oidc_nonce_mismatch",
                "ID token nonce does not match login session",
            ));
        }

        if claims.sub.trim().is_empty() {
            return Err(AuthError::unauthorized(
                "oidc_missing_sub",
                "ID token missing subject claim",
            ));
        }

        Ok(VerifiedOidcClaims {
            provider: self.config.slug.clone(),
            subject: claims.sub,
            email: claims
                .email
                .map(|e| e.trim().to_ascii_lowercase())
                .filter(|e| !e.is_empty()),
            email_verified: claims.email_verified.unwrap_or(false),
            name: claims.name.filter(|s| !s.trim().is_empty()),
            preferred_username: claims.preferred_username.filter(|s| !s.trim().is_empty()),
        })
    }
}

/// Computes the RFC 7636 PKCE `S256` code challenge for `code_verifier`.
#[must_use]
pub fn pkce_s256_challenge(code_verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(sha256_bytes(code_verifier.as_bytes()))
}

#[derive(Debug, Deserialize)]
struct TokenEndpointResponse {
    id_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct JwtHeader {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AudClaim {
    Single(String),
    Multiple(Vec<String>),
}

impl AudClaim {
    fn contains(&self, expected: &str) -> bool {
        match self {
            Self::Single(s) => s == expected,
            Self::Multiple(list) => list.iter().any(|s| s == expected),
        }
    }
}

#[derive(Debug, Deserialize)]
struct IdTokenClaims {
    iss: String,
    sub: String,
    aud: AudClaim,
    exp: u64,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    email_verified: Option<bool>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    preferred_username: Option<String>,
}

fn select_jwk<'a>(jwks: &'a JwksDocument, kid: Option<&str>, alg: &str) -> Option<&'a JwkKey> {
    let expected_kty = match alg {
        "RS256" => "RSA",
        "ES256" => "EC",
        _ => return None,
    };
    if let Some(target_kid) = kid {
        return jwks.keys.iter().find(|k| {
            k.kty == expected_kty
                && k.kid.as_deref() == Some(target_kid)
                && k.key_use.as_deref().is_none_or(|u| u == "sig")
                && k.alg.as_deref().is_none_or(|a| a == alg)
        });
    }
    let matching: Vec<&JwkKey> = jwks
        .keys
        .iter()
        .filter(|k| {
            k.kty == expected_kty
                && k.key_use.as_deref().is_none_or(|u| u == "sig")
                && k.alg.as_deref().is_none_or(|a| a == alg)
        })
        .collect();
    if matching.len() == 1 {
        Some(matching[0])
    } else {
        None
    }
}

fn verify_jwt_signature(
    alg: &str,
    jwk: &JwkKey,
    signing_input: &[u8],
    sig_bytes: &[u8],
) -> Result<(), AuthError> {
    match alg {
        "RS256" => {
            let n_b64 = jwk.n.as_deref().ok_or_else(|| {
                AuthError::unauthorized("invalid_jwk", "RSA JWK missing modulus 'n'")
            })?;
            let e_b64 = jwk.e.as_deref().ok_or_else(|| {
                AuthError::unauthorized("invalid_jwk", "RSA JWK missing exponent 'e'")
            })?;
            let n = decode_jwt_b64(n_b64, "jwk.n")?;
            let e = decode_jwt_b64(e_b64, "jwk.e")?;
            let pub_key =
                rsa::RsaPublicKey::new(BigUint::from_bytes_be(&n), BigUint::from_bytes_be(&e))
                    .map_err(|_| AuthError::unauthorized("invalid_jwk", "malformed RSA JWK"))?;
            let verifier = rsa::pkcs1v15::VerifyingKey::<Sha256>::new(pub_key);
            let sig = rsa::pkcs1v15::Signature::try_from(sig_bytes).map_err(|_| {
                AuthError::unauthorized("invalid_id_token_signature", "malformed RS256 signature")
            })?;
            verifier.verify(signing_input, &sig).map_err(|_| {
                AuthError::unauthorized(
                    "invalid_id_token_signature",
                    "ID token RS256 signature verification failed",
                )
            })
        }
        "ES256" => {
            if jwk.crv.as_deref() != Some("P-256") {
                return Err(AuthError::unauthorized(
                    "invalid_jwk",
                    "ES256 JWK must use P-256 curve",
                ));
            }
            let x_b64 = jwk.x.as_deref().ok_or_else(|| {
                AuthError::unauthorized("invalid_jwk", "EC JWK missing coordinate 'x'")
            })?;
            let y_b64 = jwk.y.as_deref().ok_or_else(|| {
                AuthError::unauthorized("invalid_jwk", "EC JWK missing coordinate 'y'")
            })?;
            let x = decode_jwt_b64(x_b64, "jwk.x")?;
            let y = decode_jwt_b64(y_b64, "jwk.y")?;
            if x.len() != 32 || y.len() != 32 {
                return Err(AuthError::unauthorized(
                    "invalid_jwk",
                    "ES256 JWK coordinates must be 32 bytes",
                ));
            }
            let mut uncompressed = [0u8; 65];
            uncompressed[0] = 0x04;
            uncompressed[1..33].copy_from_slice(&x);
            uncompressed[33..65].copy_from_slice(&y);
            let point = p256::EncodedPoint::from_bytes(uncompressed)
                .map_err(|_| AuthError::unauthorized("invalid_jwk", "invalid EC JWK point"))?;
            let verifier = p256::ecdsa::VerifyingKey::from_encoded_point(&point)
                .map_err(|_| AuthError::unauthorized("invalid_jwk", "invalid EC verifying key"))?;
            let sig = p256::ecdsa::Signature::from_slice(sig_bytes)
                .or_else(|_| p256::ecdsa::Signature::from_der(sig_bytes))
                .map_err(|_| {
                    AuthError::unauthorized(
                        "invalid_id_token_signature",
                        "malformed ES256 signature",
                    )
                })?;
            verifier.verify(signing_input, &sig).map_err(|_| {
                AuthError::unauthorized(
                    "invalid_id_token_signature",
                    "ID token ES256 signature verification failed",
                )
            })
        }
        _ => Err(AuthError::unauthorized(
            "unsupported_jwt_alg",
            "unsupported JWT algorithm",
        )),
    }
}

fn decode_jwt_b64(segment: &str, part: &'static str) -> Result<Vec<u8>, AuthError> {
    URL_SAFE_NO_PAD
        .decode(segment.trim_end_matches('='))
        .map_err(|err| {
            AuthError::unauthorized(
                "invalid_id_token",
                format!("invalid base64url in JWT {part}: {err}"),
            )
        })
}
