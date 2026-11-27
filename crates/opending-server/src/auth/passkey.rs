//! Self-contained WebAuthn passkey challenge store, CBOR/COSE key parsing, and
//! ES256/RS256 assertion signature verification.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ciborium::Value as CborValue;
use opending_core::{Timestamp, UserId};
use p256::ecdsa::signature::Verifier as _;
use rsa::BigUint;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use url::Url;
use uuid::Uuid;

use crate::auth::crypto::{
    constant_time_eq, constant_time_str_eq, generate_random_token, now_timestamp, sha256_bytes,
};
use crate::auth::error::AuthError;
use crate::db::{OidcIdentity, Repository};

/// Reserved internal `oidc_identities.provider` namespace used to persist WebAuthn passkeys.
pub const PASSKEY_STORAGE_PROVIDER: &str = "__opending_passkey__";
/// Default WebAuthn challenge TTL in seconds (5 minutes).
pub const DEFAULT_PASSKEY_CHALLENGE_TTL_SECS: u64 = 300;
/// Maximum concurrent in-flight WebAuthn challenges (bounded memory).
pub const MAX_PASSKEY_CHALLENGES: usize = 2_048;

const FLAG_USER_PRESENT: u8 = 0x01;
const FLAG_ATTESTED_CREDENTIAL_DATA: u8 = 0x40;

/// Type of in-flight WebAuthn ceremony.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasskeyChallengeKind {
    /// Authenticated user registering a new passkey.
    Registration {
        /// Owning user ID.
        user_id: UserId,
    },
    /// Passwordless or discoverable passkey authentication.
    Authentication {
        /// Optional user ID when login was initiated with an email hint.
        user_id: Option<UserId>,
    },
}

/// Single-use ephemeral WebAuthn challenge entry.
#[derive(Debug, Clone)]
pub struct PendingPasskeyChallenge {
    /// Challenge identifier returned to the client for correlation.
    pub challenge_id: String,
    /// Base64url-encoded 32-byte random challenge.
    pub challenge: String,
    /// Ceremony kind (`Registration` or `Authentication`).
    pub kind: PasskeyChallengeKind,
    /// Expiration instant.
    pub expires_at: Instant,
}

/// Bounded, thread-safe, single-use challenge store for WebAuthn ceremonies.
#[derive(Debug, Clone)]
pub struct PasskeyChallengeStore {
    ttl: Duration,
    max_entries: usize,
    entries: Arc<Mutex<HashMap<String, PendingPasskeyChallenge>>>,
}

impl Default for PasskeyChallengeStore {
    fn default() -> Self {
        Self::new(
            Duration::from_secs(DEFAULT_PASSKEY_CHALLENGE_TTL_SECS),
            MAX_PASSKEY_CHALLENGES,
        )
    }
}

impl PasskeyChallengeStore {
    /// Creates a new bounded challenge store.
    #[must_use]
    pub fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            ttl,
            max_entries: max_entries.max(1),
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Generates and stores a new single-use WebAuthn challenge.
    pub fn create(&self, kind: PasskeyChallengeKind) -> PendingPasskeyChallenge {
        let now = Instant::now();
        let entry = PendingPasskeyChallenge {
            challenge_id: Uuid::now_v7().to_string(),
            challenge: generate_random_token(32),
            kind,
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
        guard.insert(entry.challenge_id.clone(), entry.clone());
        entry
    }

    /// Atomically consumes a challenge by `challenge_id` (single-use; rejects expired entries).
    pub fn take(&self, challenge_id: &str) -> Result<PendingPasskeyChallenge, AuthError> {
        let now = Instant::now();
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = guard.remove(challenge_id) else {
            return Err(AuthError::bad_request(
                "invalid_passkey_challenge",
                "passkey challenge is missing, expired, or already consumed",
            ));
        };
        if entry.expires_at <= now {
            return Err(AuthError::bad_request(
                "expired_passkey_challenge",
                "passkey challenge has expired",
            ));
        }
        Ok(entry)
    }
}

/// Supported COSE public key algorithms stored for registered passkeys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "alg", rename_all = "UPPERCASE")]
pub enum StoredPasskeyKey {
    /// ECDSA P-256 with SHA-256 (COSE algorithm `-7`).
    Es256 {
        /// Base64url-encoded 32-byte X affine coordinate.
        x: String,
        /// Base64url-encoded 32-byte Y affine coordinate.
        y: String,
    },
    /// RSASSA-PKCS1-v1_5 with SHA-256 (COSE algorithm `-257`).
    Rs256 {
        /// Base64url-encoded big-endian modulus `n`.
        n: String,
        /// Base64url-encoded big-endian public exponent `e`.
        e: String,
    },
}

/// Persisted WebAuthn passkey credential record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasskeyRecord {
    /// Base64url-encoded credential ID.
    pub credential_id: String,
    /// Owning user ID.
    pub user_id: UserId,
    /// Human-readable authenticator label.
    pub label: String,
    /// Parsed COSE public key.
    pub public_key: StoredPasskeyKey,
    /// Monotonic signature counter reported by the authenticator.
    pub sign_count: u32,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last authentication timestamp (UTC epoch ms).
    pub last_used_at: Option<Timestamp>,
}

/// Parsed WebAuthn registration attestation output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAttestation {
    /// Base64url-encoded credential identifier.
    pub credential_id: String,
    /// Parsed COSE public key.
    pub public_key: StoredPasskeyKey,
    /// Initial signature counter.
    pub sign_count: u32,
}

#[derive(Debug, Deserialize)]
struct ClientDataJson {
    #[serde(rename = "type")]
    ceremony_type: String,
    challenge: String,
    origin: String,
}

/// Verifies base64url-encoded `clientDataJSON` and returns its SHA-256 digest.
pub fn verify_client_data(
    client_data_json_b64: &str,
    expected_type: &str,
    expected_challenge: &str,
    allowed_origins: &[String],
) -> Result<[u8; 32], AuthError> {
    let raw = decode_b64url(client_data_json_b64, "client_data_json")?;
    let hash = sha256_bytes(&raw);
    let parsed: ClientDataJson = serde_json::from_slice(&raw).map_err(|err| {
        AuthError::bad_request(
            "invalid_client_data",
            format!("malformed clientDataJSON: {err}"),
        )
    })?;

    if parsed.ceremony_type != expected_type {
        return Err(AuthError::bad_request(
            "invalid_client_data_type",
            format!("expected clientDataJSON type '{expected_type}'"),
        ));
    }

    if !constant_time_str_eq(&parsed.challenge, expected_challenge) {
        return Err(AuthError::bad_request(
            "challenge_mismatch",
            "passkey challenge mismatch",
        ));
    }

    let normalized_origin = normalize_origin(&parsed.origin).ok_or_else(|| {
        AuthError::bad_request("invalid_origin", "invalid origin in clientDataJSON")
    })?;
    if !allowed_origins
        .iter()
        .filter_map(|o| normalize_origin(o))
        .any(|allowed| allowed == normalized_origin)
    {
        return Err(AuthError::forbidden(
            "origin_mismatch",
            "passkey origin does not match relying party",
        ));
    }

    Ok(hash)
}

/// Parses and validates a WebAuthn CBOR `attestationObject` (`authData` + COSE public key).
pub fn parse_attestation_object(
    attestation_object_b64: &str,
    expected_rp_id: &str,
) -> Result<ParsedAttestation, AuthError> {
    let raw = decode_b64url(attestation_object_b64, "attestation_object")?;
    let cbor: CborValue = ciborium::from_reader(raw.as_slice()).map_err(|err| {
        AuthError::bad_request(
            "invalid_attestation_cbor",
            format!("malformed CBOR attestationObject: {err}"),
        )
    })?;

    let auth_data = extract_cbor_map_bytes(&cbor, "authData").ok_or_else(|| {
        AuthError::bad_request("missing_auth_data", "attestationObject missing authData")
    })?;

    if auth_data.len() < 55 {
        return Err(AuthError::bad_request(
            "invalid_auth_data",
            "attestation authData is too short",
        ));
    }

    let expected_rp_hash = sha256_bytes(expected_rp_id.as_bytes());
    if !constant_time_eq(&auth_data[0..32], &expected_rp_hash) {
        return Err(AuthError::bad_request(
            "rp_id_hash_mismatch",
            "authenticator rpIdHash does not match relying party",
        ));
    }

    let flags = auth_data[32];
    if (flags & FLAG_USER_PRESENT) == 0 {
        return Err(AuthError::bad_request(
            "user_not_present",
            "authenticator did not assert user presence",
        ));
    }
    if (flags & FLAG_ATTESTED_CREDENTIAL_DATA) == 0 {
        return Err(AuthError::bad_request(
            "missing_attested_credential",
            "registration authData missing attested credential data",
        ));
    }

    let sign_count =
        u32::from_be_bytes([auth_data[33], auth_data[34], auth_data[35], auth_data[36]]);
    let cred_id_len = u16::from_be_bytes([auth_data[53], auth_data[54]]) as usize;
    if cred_id_len == 0 || auth_data.len() <= 55 + cred_id_len {
        return Err(AuthError::bad_request(
            "invalid_credential_id",
            "attested credential ID length out of bounds",
        ));
    }

    let credential_id_bytes = &auth_data[55..55 + cred_id_len];
    let cose_bytes = &auth_data[55 + cred_id_len..];
    let public_key = parse_cose_public_key(cose_bytes)?;

    Ok(ParsedAttestation {
        credential_id: URL_SAFE_NO_PAD.encode(credential_id_bytes),
        public_key,
        sign_count,
    })
}

/// Verifies a WebAuthn assertion (`authenticatorData` + `clientDataHash` + signature + `signCount`).
///
/// Returns the verified updated `sign_count` on success.
pub fn verify_assertion(
    authenticator_data_b64: &str,
    client_data_hash: &[u8; 32],
    signature_b64: &str,
    expected_rp_id: &str,
    stored: &PasskeyRecord,
) -> Result<u32, AuthError> {
    let auth_data = decode_b64url(authenticator_data_b64, "authenticator_data")?;
    if auth_data.len() < 37 {
        return Err(AuthError::bad_request(
            "invalid_auth_data",
            "assertion authenticatorData is too short",
        ));
    }

    let expected_rp_hash = sha256_bytes(expected_rp_id.as_bytes());
    if !constant_time_eq(&auth_data[0..32], &expected_rp_hash) {
        return Err(AuthError::unauthorized(
            "rp_id_hash_mismatch",
            "authenticator rpIdHash does not match relying party",
        ));
    }

    let flags = auth_data[32];
    if (flags & FLAG_USER_PRESENT) == 0 {
        return Err(AuthError::unauthorized(
            "user_not_present",
            "authenticator did not assert user presence",
        ));
    }

    let new_sign_count =
        u32::from_be_bytes([auth_data[33], auth_data[34], auth_data[35], auth_data[36]]);
    if (stored.sign_count > 0 || new_sign_count > 0) && new_sign_count <= stored.sign_count {
        return Err(AuthError::unauthorized(
            "sign_count_regression",
            "authenticator signature counter did not advance",
        ));
    }

    let sig_bytes = decode_b64url(signature_b64, "signature")?;
    let mut signed_payload = Vec::with_capacity(auth_data.len() + 32);
    signed_payload.extend_from_slice(&auth_data);
    signed_payload.extend_from_slice(client_data_hash);

    match &stored.public_key {
        StoredPasskeyKey::Es256 { x, y } => {
            let x_bytes = decode_b64url(x, "public_key.x")?;
            let y_bytes = decode_b64url(y, "public_key.y")?;
            let verifying_key = es256_verifying_key(&x_bytes, &y_bytes)?;
            let sig = p256::ecdsa::Signature::from_der(&sig_bytes)
                .or_else(|_| p256::ecdsa::Signature::from_slice(&sig_bytes))
                .map_err(|_| {
                    AuthError::unauthorized("invalid_signature", "malformed ES256 signature")
                })?;
            verifying_key.verify(&signed_payload, &sig).map_err(|_| {
                AuthError::unauthorized("invalid_signature", "passkey ES256 signature invalid")
            })?;
        }
        StoredPasskeyKey::Rs256 { n, e } => {
            let n_bytes = decode_b64url(n, "public_key.n")?;
            let e_bytes = decode_b64url(e, "public_key.e")?;
            let pub_key = rsa::RsaPublicKey::new(
                BigUint::from_bytes_be(&n_bytes),
                BigUint::from_bytes_be(&e_bytes),
            )
            .map_err(|_| {
                AuthError::Internal("stored passkey RSA public key invalid".to_string())
            })?;
            let verifying_key = rsa::pkcs1v15::VerifyingKey::<Sha256>::new(pub_key);
            let sig = rsa::pkcs1v15::Signature::try_from(sig_bytes.as_slice()).map_err(|_| {
                AuthError::unauthorized("invalid_signature", "malformed RS256 signature")
            })?;
            verifying_key.verify(&signed_payload, &sig).map_err(|_| {
                AuthError::unauthorized("invalid_signature", "passkey RS256 signature invalid")
            })?;
        }
    }

    Ok(new_sign_count)
}

fn parse_cose_public_key(cose_bytes: &[u8]) -> Result<StoredPasskeyKey, AuthError> {
    let cbor: CborValue = ciborium::from_reader(cose_bytes).map_err(|err| {
        AuthError::bad_request(
            "invalid_cose_key",
            format!("malformed CBOR COSE public key: {err}"),
        )
    })?;

    let kty = extract_cbor_int_key_i64(&cbor, 1).ok_or_else(|| {
        AuthError::bad_request("invalid_cose_key", "COSE key missing kty parameter")
    })?;
    let alg = extract_cbor_int_key_i64(&cbor, 3).ok_or_else(|| {
        AuthError::bad_request("invalid_cose_key", "COSE key missing alg parameter")
    })?;

    match (kty, alg) {
        (2, -7) => {
            let crv = extract_cbor_int_key_i64(&cbor, -1);
            if crv != Some(1) {
                return Err(AuthError::bad_request(
                    "unsupported_cose_curve",
                    "only P-256 (crv=1) is supported for ES256 passkeys",
                ));
            }
            let x = extract_cbor_int_key_bytes(&cbor, -2).ok_or_else(|| {
                AuthError::bad_request("invalid_cose_key", "COSE EC2 key missing x coordinate")
            })?;
            let y = extract_cbor_int_key_bytes(&cbor, -3).ok_or_else(|| {
                AuthError::bad_request("invalid_cose_key", "COSE EC2 key missing y coordinate")
            })?;
            let _ = es256_verifying_key(&x, &y)?;
            Ok(StoredPasskeyKey::Es256 {
                x: URL_SAFE_NO_PAD.encode(x),
                y: URL_SAFE_NO_PAD.encode(y),
            })
        }
        (3, -257) => {
            let n = extract_cbor_int_key_bytes(&cbor, -1).ok_or_else(|| {
                AuthError::bad_request("invalid_cose_key", "COSE RSA key missing modulus n")
            })?;
            let e = extract_cbor_int_key_bytes(&cbor, -2).ok_or_else(|| {
                AuthError::bad_request("invalid_cose_key", "COSE RSA key missing exponent e")
            })?;
            rsa::RsaPublicKey::new(BigUint::from_bytes_be(&n), BigUint::from_bytes_be(&e))
                .map_err(|err| {
                    AuthError::bad_request(
                        "invalid_cose_key",
                        format!("invalid RSA COSE public key: {err}"),
                    )
                })?;
            Ok(StoredPasskeyKey::Rs256 {
                n: URL_SAFE_NO_PAD.encode(n),
                e: URL_SAFE_NO_PAD.encode(e),
            })
        }
        _ => Err(AuthError::bad_request(
            "unsupported_cose_algorithm",
            format!("unsupported COSE key type/algorithm ({kty}/{alg})"),
        )),
    }
}

fn es256_verifying_key(x: &[u8], y: &[u8]) -> Result<p256::ecdsa::VerifyingKey, AuthError> {
    if x.len() != 32 || y.len() != 32 {
        return Err(AuthError::bad_request(
            "invalid_ec_coordinates",
            "ES256 coordinates must be 32 bytes each",
        ));
    }
    let mut uncompressed = [0u8; 65];
    uncompressed[0] = 0x04;
    uncompressed[1..33].copy_from_slice(x);
    uncompressed[33..65].copy_from_slice(y);
    let point = p256::EncodedPoint::from_bytes(uncompressed).map_err(|_| {
        AuthError::bad_request("invalid_ec_point", "invalid P-256 public key point")
    })?;
    p256::ecdsa::VerifyingKey::from_encoded_point(&point).map_err(|_| {
        AuthError::bad_request(
            "invalid_ec_point",
            "P-256 point is not a valid verifying key",
        )
    })
}

fn extract_cbor_map_bytes(value: &CborValue, key: &str) -> Option<Vec<u8>> {
    let CborValue::Map(entries) = value else {
        return None;
    };
    for (k, v) in entries {
        if let CborValue::Text(s) = k
            && s == key
            && let CborValue::Bytes(bytes) = v
        {
            return Some(bytes.clone());
        }
    }
    None
}

fn extract_cbor_int_key_i64(value: &CborValue, target: i64) -> Option<i64> {
    let CborValue::Map(entries) = value else {
        return None;
    };
    for (k, v) in entries {
        if let CborValue::Integer(int_key) = k
            && i128::from(*int_key) == i128::from(target)
            && let CborValue::Integer(int_val) = v
        {
            return i64::try_from(i128::from(*int_val)).ok();
        }
    }
    None
}

fn extract_cbor_int_key_bytes(value: &CborValue, target: i64) -> Option<Vec<u8>> {
    let CborValue::Map(entries) = value else {
        return None;
    };
    for (k, v) in entries {
        if let CborValue::Integer(int_key) = k
            && i128::from(*int_key) == i128::from(target)
            && let CborValue::Bytes(bytes) = v
        {
            return Some(bytes.clone());
        }
    }
    None
}

fn decode_b64url(input: &str, field: &'static str) -> Result<Vec<u8>, AuthError> {
    URL_SAFE_NO_PAD
        .decode(input.trim_end_matches('='))
        .map_err(|err| {
            AuthError::bad_request(
                "invalid_base64url",
                format!("invalid base64url in {field}: {err}"),
            )
        })
}

/// Normalizes a URL/origin string into `scheme://host[:port]`.
#[must_use]
pub fn normalize_origin(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let default_port = if scheme == "https" { 443 } else { 80 };
    match parsed.port() {
        Some(port) if port != default_port => Some(format!("{scheme}://{host}:{port}")),
        _ => Some(format!("{scheme}://{host}")),
    }
}

/// Extracts the WebAuthn Relying Party ID (effective domain / hostname) from a public URL.
#[must_use]
pub fn rp_id_from_public_url(public_url: &str) -> String {
    Url::parse(public_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .unwrap_or_else(|| "localhost".to_string())
}

/// Persists a newly registered [`PasskeyRecord`] via `oidc_identities`.
pub async fn save_passkey(
    repo: &dyn Repository,
    record: &PasskeyRecord,
) -> Result<Uuid, AuthError> {
    let now = now_timestamp();
    let serialized = serde_json::to_string(record)
        .map_err(|err| AuthError::Internal(format!("failed to serialize passkey: {err}")))?;
    let id = Uuid::now_v7();
    let identity = OidcIdentity {
        id,
        user_id: record.user_id,
        provider: PASSKEY_STORAGE_PROVIDER.to_string(),
        subject: record.credential_id.clone(),
        email: Some(serialized),
        created_at: now,
        updated_at: now,
    };
    repo.create_oidc_identity(&identity).await?;
    Ok(id)
}

/// Looks up a registered passkey by base64url `credential_id`.
pub async fn get_passkey_by_credential_id(
    repo: &dyn Repository,
    credential_id: &str,
) -> Result<Option<(Uuid, PasskeyRecord)>, AuthError> {
    let Some(identity) = repo
        .get_oidc_identity(PASSKEY_STORAGE_PROVIDER, credential_id)
        .await?
    else {
        return Ok(None);
    };
    let payload = identity.email.ok_or_else(|| {
        AuthError::Internal("corrupted passkey record: missing payload".to_string())
    })?;
    let record: PasskeyRecord = serde_json::from_str(&payload)
        .map_err(|err| AuthError::Internal(format!("corrupted passkey JSON: {err}")))?;
    Ok(Some((identity.id, record)))
}

/// Lists all registered passkeys for `user_id`.
pub async fn list_user_passkeys(
    repo: &dyn Repository,
    user_id: UserId,
) -> Result<Vec<PasskeyRecord>, AuthError> {
    let identities = repo.list_oidc_identities(user_id).await?;
    let mut out = Vec::new();
    for identity in identities {
        if identity.provider != PASSKEY_STORAGE_PROVIDER {
            continue;
        }
        if let Some(payload) = identity.email
            && let Ok(record) = serde_json::from_str::<PasskeyRecord>(&payload)
        {
            out.push(record);
        }
    }
    Ok(out)
}

/// Updates a passkey record (e.g., advancing `sign_count` and `last_used_at`).
pub async fn replace_passkey(
    repo: &dyn Repository,
    existing_id: Uuid,
    record: &PasskeyRecord,
) -> Result<Uuid, AuthError> {
    repo.delete_oidc_identity(existing_id).await?;
    save_passkey(repo, record).await
}
