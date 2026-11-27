//! RFC 6238 TOTP (HMAC-SHA1 / HMAC-SHA256) and single-use hashed recovery codes.

use std::fmt;

use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use opending_core::UserId;
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::Sha256;
use url::form_urlencoded;
use uuid::Uuid;

use crate::auth::crypto::{
    constant_time_str_eq, generate_random_bytes, generate_recovery_codes, hash_recovery_code,
    now_timestamp,
};
use crate::auth::error::AuthError;
use crate::db::{OidcIdentity, Repository};

/// Reserved internal `oidc_identities.provider` namespace used to persist TOTP records
/// without modifying core database migrations.
pub const TOTP_STORAGE_PROVIDER: &str = "__opending_totp__";

/// Default TOTP code digit count (RFC 6238 standard).
pub const DEFAULT_TOTP_DIGITS: u32 = 6;
/// Default TOTP time-step period in seconds.
pub const DEFAULT_TOTP_PERIOD_SECS: u64 = 30;
/// Default TOTP clock-skew window (`+/- 1` step = 90s total acceptance window).
pub const DEFAULT_TOTP_SKEW_STEPS: u64 = 1;
/// Default number of single-use recovery codes generated during TOTP enrollment.
pub const DEFAULT_RECOVERY_CODE_COUNT: usize = 8;

/// Supported HMAC digest algorithms for RFC 6238 TOTP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TotpAlgorithm {
    /// HMAC-SHA1 (universal authenticator app default).
    #[default]
    Sha1,
    /// HMAC-SHA256.
    Sha256,
}

impl TotpAlgorithm {
    /// Returns the `otpauth://` algorithm query parameter value.
    #[must_use]
    pub const fn as_otpauth_str(&self) -> &'static str {
        match self {
            Self::Sha1 => "SHA1",
            Self::Sha256 => "SHA256",
        }
    }
}

/// Persisted TOTP enrollment state for a user (secret is redacted in `Debug`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TotpRecord {
    /// Base32-encoded (unpadded) shared TOTP secret.
    pub secret_b32: String,
    /// HMAC algorithm (`SHA1` or `SHA256`).
    pub algorithm: TotpAlgorithm,
    /// Number of decimal digits (default `6`).
    pub digits: u32,
    /// Time-step period in seconds (default `30`).
    pub period: u64,
    /// `true` once the user has proven possession via `/api/v1/auth/totp/verify`.
    pub enabled: bool,
    /// Remaining single-use SHA-256 recovery code hashes (plaintext is never stored).
    pub recovery_code_hashes: Vec<String>,
    /// Last accepted TOTP time step (prevents replay within the same 30s window).
    #[serde(default)]
    pub last_used_step: Option<u64>,
}

impl fmt::Debug for TotpRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TotpRecord")
            .field("secret_b32", &"[REDACTED]")
            .field("algorithm", &self.algorithm)
            .field("digits", &self.digits)
            .field("period", &self.period)
            .field("enabled", &self.enabled)
            .field("remaining_recovery_codes", &self.recovery_code_hashes.len())
            .field("last_used_step", &self.last_used_step)
            .finish()
    }
}

/// Result of initializing TOTP setup before verification (secrets redacted in `Debug`).
#[derive(Clone, PartialEq, Eq)]
pub struct TotpEnrollment {
    /// Newly created `TotpRecord` (`enabled: false`).
    pub record: TotpRecord,
    /// `otpauth://totp/...` provisioning URI for QR code scanners.
    pub otpauth_uri: String,
    /// Plaintext single-use recovery codes returned ONCE to the user.
    pub recovery_codes: Vec<String>,
}

impl fmt::Debug for TotpEnrollment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TotpEnrollment")
            .field("record", &self.record)
            .field("otpauth_uri", &"[REDACTED]")
            .field("recovery_codes_count", &self.recovery_codes.len())
            .finish()
    }
}

/// Generates a random 160-bit Base32 (unpadded) TOTP secret.
#[must_use]
pub fn generate_totp_secret() -> String {
    let raw = generate_random_bytes::<20>();
    BASE32_NOPAD.encode(&raw)
}

/// Decodes a Base32 TOTP secret (case-insensitive, ignoring spaces and `=` padding).
pub fn decode_totp_secret(secret_b32: &str) -> Result<Vec<u8>, AuthError> {
    let normalized: String = secret_b32
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '=')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if normalized.is_empty() {
        return Err(AuthError::Internal("empty TOTP secret".to_string()));
    }
    BASE32_NOPAD
        .decode(normalized.as_bytes())
        .map_err(|err| AuthError::Internal(format!("invalid Base32 TOTP secret: {err}")))
}

/// Computes an RFC 6238 TOTP code for a specific UNIX timestamp in seconds.
pub fn compute_totp_code(
    secret_b32: &str,
    timestamp_secs: u64,
    algorithm: TotpAlgorithm,
    digits: u32,
    period: u64,
) -> Result<String, AuthError> {
    if !(6..=8).contains(&digits) || period == 0 {
        return Err(AuthError::Internal("invalid TOTP parameters".to_string()));
    }
    let key = decode_totp_secret(secret_b32)?;
    let step = timestamp_secs / period;
    compute_hotp_code(&key, step, algorithm, digits)
}

fn compute_hotp_code(
    key: &[u8],
    counter: u64,
    algorithm: TotpAlgorithm,
    digits: u32,
) -> Result<String, AuthError> {
    let counter_bytes = counter.to_be_bytes();
    let digest: Vec<u8> = match algorithm {
        TotpAlgorithm::Sha1 => {
            let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(key)
                .map_err(|err| AuthError::Internal(format!("HMAC-SHA1 init failed: {err}")))?;
            mac.update(&counter_bytes);
            mac.finalize().into_bytes().to_vec()
        }
        TotpAlgorithm::Sha256 => {
            let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key)
                .map_err(|err| AuthError::Internal(format!("HMAC-SHA256 init failed: {err}")))?;
            mac.update(&counter_bytes);
            mac.finalize().into_bytes().to_vec()
        }
    };

    let offset = (digest[digest.len() - 1] & 0x0f) as usize;
    let bin_code = (u32::from(digest[offset] & 0x7f) << 24)
        | (u32::from(digest[offset + 1]) << 16)
        | (u32::from(digest[offset + 2]) << 8)
        | u32::from(digest[offset + 3]);

    let modulus = 10u32.pow(digits);
    let otp = bin_code % modulus;
    Ok(format!("{otp:0width$}", width = digits as usize))
}

/// Verifies a user-supplied TOTP code within `+/- skew` time steps using constant-time comparison.
///
/// Returns `Ok(Some(matched_step))` on match or `Ok(None)` if invalid.
pub fn verify_totp_code(
    secret_b32: &str,
    code: &str,
    timestamp_secs: u64,
    algorithm: TotpAlgorithm,
    digits: u32,
    period: u64,
    skew: u64,
) -> Result<Option<u64>, AuthError> {
    let cleaned: String = code.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if cleaned.len() != digits as usize || !cleaned.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    if period == 0 {
        return Err(AuthError::Internal("invalid TOTP period".to_string()));
    }

    let key = decode_totp_secret(secret_b32)?;
    let current_step = timestamp_secs / period;
    let start_step = current_step.saturating_sub(skew);
    let end_step = current_step.saturating_add(skew);

    let mut matched: Option<u64> = None;
    for step in start_step..=end_step {
        let expected = compute_hotp_code(&key, step, algorithm, digits)?;
        if constant_time_str_eq(&cleaned, &expected) {
            matched = Some(step);
        }
    }
    Ok(matched)
}

/// Builds a standard `otpauth://totp/...` provisioning URI.
#[must_use]
pub fn build_otpauth_uri(
    issuer: &str,
    account: &str,
    secret_b32: &str,
    algorithm: TotpAlgorithm,
    digits: u32,
    period: u64,
) -> String {
    let encoded_issuer: String = form_urlencoded::byte_serialize(issuer.as_bytes()).collect();
    let encoded_account: String = form_urlencoded::byte_serialize(account.as_bytes()).collect();
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("secret", secret_b32)
        .append_pair("issuer", issuer)
        .append_pair("algorithm", algorithm.as_otpauth_str())
        .append_pair("digits", &digits.to_string())
        .append_pair("period", &period.to_string())
        .finish();
    format!("otpauth://totp/{encoded_issuer}:{encoded_account}?{query}")
}

/// Creates a fresh pending [`TotpEnrollment`] with a random secret and single-use recovery codes.
#[must_use]
pub fn create_totp_enrollment(
    issuer: &str,
    account: &str,
    algorithm: TotpAlgorithm,
) -> TotpEnrollment {
    let secret_b32 = generate_totp_secret();
    let pairs = generate_recovery_codes(DEFAULT_RECOVERY_CODE_COUNT);
    let recovery_codes = pairs.iter().map(|(plain, _)| plain.clone()).collect();
    let recovery_code_hashes = pairs.into_iter().map(|(_, hash)| hash).collect();

    let otpauth_uri = build_otpauth_uri(
        issuer,
        account,
        &secret_b32,
        algorithm,
        DEFAULT_TOTP_DIGITS,
        DEFAULT_TOTP_PERIOD_SECS,
    );

    let record = TotpRecord {
        secret_b32,
        algorithm,
        digits: DEFAULT_TOTP_DIGITS,
        period: DEFAULT_TOTP_PERIOD_SECS,
        enabled: false,
        recovery_code_hashes,
        last_used_step: None,
    };

    TotpEnrollment {
        record,
        otpauth_uri,
        recovery_codes,
    }
}

/// Verifies a recovery code against `record` in constant time and removes it on success.
pub fn consume_recovery_code(record: &mut TotpRecord, candidate: &str) -> bool {
    let candidate_hash = hash_recovery_code(candidate);
    let mut matched_idx: Option<usize> = None;
    for (idx, stored_hash) in record.recovery_code_hashes.iter().enumerate() {
        if constant_time_str_eq(stored_hash, &candidate_hash) {
            matched_idx = Some(idx);
        }
    }
    if let Some(idx) = matched_idx {
        record.recovery_code_hashes.remove(idx);
        true
    } else {
        false
    }
}

/// Verifies either a live TOTP code (rejecting replayed steps) or a single-use recovery code.
///
/// Mutates `record` (`last_used_step` or removes the consumed recovery code) on success.
pub fn verify_totp_or_recovery(
    record: &mut TotpRecord,
    code: &str,
    timestamp_secs: u64,
    allow_recovery: bool,
) -> Result<bool, AuthError> {
    if let Some(step) = verify_totp_code(
        &record.secret_b32,
        code,
        timestamp_secs,
        record.algorithm,
        record.digits,
        record.period,
        DEFAULT_TOTP_SKEW_STEPS,
    )? {
        if record.last_used_step.is_some_and(|prev| step <= prev) {
            return Ok(false);
        }
        record.last_used_step = Some(step);
        return Ok(true);
    }

    Ok(allow_recovery && consume_recovery_code(record, code))
}

/// Loads a user's persisted [`TotpRecord`] (if enrolled or pending verification).
pub async fn load_totp_record(
    repo: &dyn Repository,
    user_id: UserId,
) -> Result<Option<(Uuid, TotpRecord)>, AuthError> {
    let subject = user_id.to_string();
    let Some(identity) = repo
        .get_oidc_identity(TOTP_STORAGE_PROVIDER, &subject)
        .await?
    else {
        return Ok(None);
    };
    let payload = identity
        .email
        .ok_or_else(|| AuthError::Internal("corrupted TOTP record: missing payload".to_string()))?;
    let record: TotpRecord = serde_json::from_str(&payload)
        .map_err(|err| AuthError::Internal(format!("corrupted TOTP record JSON: {err}")))?;
    Ok(Some((identity.id, record)))
}

/// Persists (inserts or replaces) a user's [`TotpRecord`].
pub async fn save_totp_record(
    repo: &dyn Repository,
    user_id: UserId,
    existing_id: Option<Uuid>,
    record: &TotpRecord,
) -> Result<Uuid, AuthError> {
    let now = now_timestamp();
    let serialized = serde_json::to_string(record)
        .map_err(|err| AuthError::Internal(format!("failed to serialize TOTP record: {err}")))?;
    if let Some(old_id) = existing_id {
        repo.delete_oidc_identity(old_id).await?;
    }
    let id = Uuid::now_v7();
    let identity = OidcIdentity {
        id,
        user_id,
        provider: TOTP_STORAGE_PROVIDER.to_string(),
        subject: user_id.to_string(),
        email: Some(serialized),
        created_at: now,
        updated_at: now,
    };
    repo.create_oidc_identity(&identity).await?;
    Ok(id)
}
