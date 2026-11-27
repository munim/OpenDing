//! Password hashing (Argon2id), SHA-256 token hashing, CSPRNG token generation,
//! and constant-time cryptographic comparison utilities.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use argon2::password_hash::SaltString;
use argon2::{Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use opending_core::Timestamp;
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::auth::error::AuthError;

/// OWASP recommended minimum Argon2id memory cost (19 MiB = 19,456 KiB).
pub const OWASP_ARGON2_MEMORY_KIB: u32 = 19_456;
/// OWASP recommended Argon2id iteration count (`t = 2`).
pub const OWASP_ARGON2_TIME_COST: u32 = 2;
/// OWASP recommended Argon2id parallelism (`p = 1`).
pub const OWASP_ARGON2_PARALLELISM: u32 = 1;

/// Required prefix for OpenDing Personal Access Tokens (`od_pat_...`).
pub const PAT_PREFIX: &str = "od_pat_";
/// Number of random bytes encoded in a newly generated PAT secret.
pub const PAT_SECRET_BYTES: usize = 32;
/// Number of random bytes encoded in a newly generated session token.
pub const SESSION_TOKEN_BYTES: usize = 32;
/// Minimum allowed local password length.
pub const MIN_PASSWORD_LEN: usize = 8;
/// Maximum allowed local password length (guards against Argon2 DoS).
pub const MAX_PASSWORD_LEN: usize = 1024;

/// Unambiguous uppercase alphanumeric alphabet for MFA recovery codes.
const RECOVERY_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Argon2id parameter configuration (defaults strictly to OWASP recommendations).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Argon2Config {
    /// Memory size in KiB.
    pub memory_kib: u32,
    /// Number of iterations.
    pub time_cost: u32,
    /// Degree of parallelism.
    pub parallelism: u32,
}

impl Default for Argon2Config {
    fn default() -> Self {
        Self {
            memory_kib: OWASP_ARGON2_MEMORY_KIB,
            time_cost: OWASP_ARGON2_TIME_COST,
            parallelism: OWASP_ARGON2_PARALLELISM,
        }
    }
}

impl Argon2Config {
    fn build_argon2(&self) -> Result<Argon2<'static>, AuthError> {
        let params = Params::new(self.memory_kib, self.time_cost, self.parallelism, Some(32))
            .map_err(|err| AuthError::Internal(format!("invalid argon2 params: {err}")))?;
        Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
    }
}

/// Validates password length bounds without logging or echoing the password.
pub fn validate_password_policy(password: &str) -> Result<(), AuthError> {
    let char_count = password.chars().count();
    if char_count < MIN_PASSWORD_LEN {
        return Err(AuthError::bad_request(
            "weak_password",
            format!("password must be at least {MIN_PASSWORD_LEN} characters"),
        ));
    }
    if password.len() > MAX_PASSWORD_LEN {
        return Err(AuthError::bad_request(
            "password_too_long",
            format!("password must not exceed {MAX_PASSWORD_LEN} bytes"),
        ));
    }
    Ok(())
}

/// Hashes a plaintext password using Argon2id with OWASP recommended parameters and a random salt.
///
/// The plaintext password is never logged or persisted.
pub fn hash_password(password: &str) -> Result<String, AuthError> {
    hash_password_with_config(password, Argon2Config::default())
}

/// Hashes a plaintext password using Argon2id with explicit [`Argon2Config`] and a random salt.
pub fn hash_password_with_config(
    password: &str,
    config: Argon2Config,
) -> Result<String, AuthError> {
    let argon2 = config.build_argon2()?;
    let salt = SaltString::generate(&mut OsRng);
    let hash = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|err| AuthError::Internal(format!("password hashing failed: {err}")))?;
    Ok(hash.to_string())
}

/// Verifies a plaintext password against a stored Argon2id PHC hash string in constant time.
pub fn verify_password(password: &str, phc_hash: &str) -> Result<bool, AuthError> {
    if password.len() > MAX_PASSWORD_LEN {
        return Ok(false);
    }
    let parsed = PasswordHash::new(phc_hash)
        .map_err(|err| AuthError::Internal(format!("stored password hash is malformed: {err}")))?;
    match Argon2::default().verify_password(password.as_bytes(), &parsed) {
        Ok(()) => Ok(true),
        Err(argon2::password_hash::Error::Password) => Ok(false),
        Err(err) => Err(AuthError::Internal(format!(
            "password verification error: {err}"
        ))),
    }
}

/// Computes the raw 32-byte SHA-256 digest of `input`.
#[must_use]
pub fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(input);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Computes the lowercase hex-encoded SHA-256 digest of `input`.
#[must_use]
pub fn sha256_hex(input: &[u8]) -> String {
    hex::encode(sha256_bytes(input))
}

/// Compares two byte slices in constant time using [`subtle::ConstantTimeEq`].
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

/// Compares two strings in constant time.
#[must_use]
pub fn constant_time_str_eq(a: &str, b: &str) -> bool {
    constant_time_eq(a.as_bytes(), b.as_bytes())
}

/// Fills a fixed-size byte array with cryptographically secure random bytes.
#[must_use]
pub fn generate_random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    OsRng.fill_bytes(&mut buf);
    buf
}

/// Generates `num_bytes` of CSPRNG entropy encoded as unpadded base64url.
#[must_use]
pub fn generate_random_token(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    OsRng.fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

/// Newly generated session token pair (plaintext is redacted in `Debug`).
#[derive(Clone, PartialEq, Eq)]
pub struct GeneratedSessionToken {
    /// Raw opaque session token sent once in the `HttpOnly` cookie.
    pub plaintext: String,
    /// Hex-encoded SHA-256 hash persisted in `user_sessions.token_hash`.
    pub hash: String,
}

impl fmt::Debug for GeneratedSessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeneratedSessionToken")
            .field("plaintext", &"[REDACTED]")
            .field("hash", &self.hash)
            .finish()
    }
}

/// Generates a new random session token and its SHA-256 hash.
#[must_use]
pub fn generate_session_token() -> GeneratedSessionToken {
    let plaintext = generate_random_token(SESSION_TOKEN_BYTES);
    let hash = sha256_hex(plaintext.as_bytes());
    GeneratedSessionToken { plaintext, hash }
}

/// Newly generated Personal Access Token (plaintext is redacted in `Debug`).
#[derive(Clone, PartialEq, Eq)]
pub struct GeneratedPat {
    /// Full PAT (`od_pat_<random>`) returned once on creation.
    pub plaintext: String,
    /// Non-secret display prefix (e.g. `od_pat_AbCdEf12`).
    pub prefix: String,
    /// Hex-encoded SHA-256 hash persisted in `personal_access_tokens.token_hash`.
    pub hash: String,
}

impl fmt::Debug for GeneratedPat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeneratedPat")
            .field("plaintext", &"[REDACTED]")
            .field("prefix", &self.prefix)
            .field("hash", &self.hash)
            .finish()
    }
}

/// Generates a new Personal Access Token (`od_pat_<base64url>`), safe prefix, and SHA-256 hash.
#[must_use]
pub fn generate_pat() -> GeneratedPat {
    let random_part = generate_random_token(PAT_SECRET_BYTES);
    let plaintext = format!("{PAT_PREFIX}{random_part}");
    let prefix_len = PAT_PREFIX.len() + 8.min(random_part.len());
    let prefix = plaintext[..prefix_len].to_string();
    let hash = sha256_hex(plaintext.as_bytes());
    GeneratedPat {
        plaintext,
        prefix,
        hash,
    }
}

/// Validates that a bearer token matches the expected `od_pat_<random>` format.
#[must_use]
pub fn is_valid_pat_format(token: &str) -> bool {
    let Some(rest) = token.strip_prefix(PAT_PREFIX) else {
        return false;
    };
    rest.len() >= 16
        && rest.len() <= 256
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Normalizes and hashes an MFA recovery code with SHA-256 domain separation.
#[must_use]
pub fn hash_recovery_code(code: &str) -> String {
    let normalized: String = code
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let mut hasher = Sha256::new();
    hasher.update(b"opending:recovery:v1:");
    hasher.update(normalized.as_bytes());
    hex::encode(hasher.finalize())
}

/// Generates `count` single-use recovery codes (`XXXX-XXXX`) alongside their SHA-256 hashes.
#[must_use]
pub fn generate_recovery_codes(count: usize) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let random = generate_random_bytes::<8>();
        let mut chars = String::with_capacity(9);
        for (idx, byte) in random.iter().enumerate() {
            if idx == 4 {
                chars.push('-');
            }
            let ch = RECOVERY_ALPHABET[(*byte as usize) % RECOVERY_ALPHABET.len()] as char;
            chars.push(ch);
        }
        let hash = hash_recovery_code(&chars);
        out.push((chars, hash));
    }
    out
}

/// Returns the current wall-clock UTC epoch timestamp in milliseconds.
#[must_use]
pub fn now_timestamp() -> Timestamp {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    Timestamp::from_millis(millis)
}

/// Returns the current wall-clock UTC epoch timestamp in seconds.
#[must_use]
pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
