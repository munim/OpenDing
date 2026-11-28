//! Webhook secret generation, AES-256-GCM encryption at rest (`OPENDING_SECRET_KEY`),
//! and HMAC-SHA256 payload signing / constant-time verification.

use std::fmt;
use std::path::{Path, PathBuf};

use aes::Aes256;
use aes::cipher::{BlockEncrypt, KeyInit};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use thiserror::Error;
use zeroize::Zeroize;

type HmacSha256 = Hmac<Sha256>;

/// Environment variable providing the master encryption key for webhook secrets at rest.
pub const SECRET_KEY_ENV: &str = "OPENDING_SECRET_KEY";

/// Default filename for the persisted `0o600` fallback secret key when `OPENDING_SECRET_KEY` is unset.
pub const FALLBACK_WEBHOOK_SECRET_KEY_FILENAME: &str = ".opending_webhook_secret.key";

/// Required prefix for newly generated webhook signing secrets (`whsec_...`).
pub const WEBHOOK_SECRET_PREFIX: &str = "whsec_";

/// Number of CSPRNG bytes used when generating a webhook signing secret.
pub const WEBHOOK_SECRET_RANDOM_BYTES: usize = 32;

/// Masked placeholder returned in webhook listing/detail responses (never reveals secret material).
pub const MASKED_SECRET_DISPLAY: &str = "whsec_••••••••";

/// Versioned envelope prefix stored in `webhooks.secret`.
const ENCRYPTED_PREFIX: &str = "enc:v1:";

/// Length of an AES-256-GCM nonce (96 bits).
const NONCE_LEN: usize = 12;

/// Length of an AES-256-GCM authentication tag (128 bits).
const TAG_LEN: usize = 16;

/// Outbound webhook signature HTTP header (`X-OpenDing-Signature-256`).
pub const HEADER_SIGNATURE_256: &str = "X-OpenDing-Signature-256";

/// Outbound webhook event type HTTP header (`X-OpenDing-Event`).
pub const HEADER_EVENT: &str = "X-OpenDing-Event";

/// Outbound webhook delivery ID HTTP header (`X-OpenDing-Delivery-Id`).
pub const HEADER_DELIVERY_ID: &str = "X-OpenDing-Delivery-Id";

/// Outbound webhook Unix epoch timestamp HTTP header (`X-OpenDing-Timestamp`).
pub const HEADER_TIMESTAMP: &str = "X-OpenDing-Timestamp";

/// Cryptographic errors produced when encrypting or decrypting webhook signing secrets.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum WebhookCryptoError {
    /// Ciphertext envelope is malformed or missing the expected version prefix.
    #[error("malformed encrypted webhook secret: {0}")]
    MalformedCiphertext(String),
    /// AES-256-GCM authentication tag check failed (wrong key, tampered data, or AAD mismatch).
    #[error("webhook secret authentication failed")]
    AuthenticationFailed,
    /// Decrypted secret bytes were not valid UTF-8.
    #[error("decrypted webhook secret is not valid UTF-8")]
    InvalidUtf8,
}

/// AES-256-GCM master cipher for encrypting webhook signing secrets at rest.
#[derive(Clone)]
pub struct SecretCipher {
    key: [u8; 32],
}

impl Drop for SecretCipher {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

impl fmt::Debug for SecretCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretCipher")
            .field("key", &"[REDACTED]")
            .finish()
    }
}

impl PartialEq for SecretCipher {
    fn eq(&self, other: &Self) -> bool {
        bool::from(self.key.ct_eq(&other.key))
    }
}

impl Eq for SecretCipher {}

impl SecretCipher {
    /// Constructs a [`SecretCipher`] directly from a 32-byte AES-256 key.
    #[must_use]
    pub const fn from_raw_key(key: [u8; 32]) -> Self {
        Self { key }
    }

    /// Derives a 32-byte AES-256 key from `OPENDING_SECRET_KEY` (accepts 64-char hex,
    /// base64/base64url 32-byte keys, or arbitrary passphrase strings via HKDF-SHA256).
    #[must_use]
    pub fn from_passphrase_or_key(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.len() == 64
            && let Ok(bytes) = hex::decode(trimmed)
            && bytes.len() == 32
        {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            return Self { key };
        }

        let unpadded = trimmed.trim_end_matches('=');
        if let Ok(bytes) = URL_SAFE_NO_PAD.decode(unpadded)
            && bytes.len() == 32
        {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            return Self { key };
        }
        if let Ok(bytes) = STANDARD.decode(trimmed)
            && bytes.len() == 32
        {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            return Self { key };
        }

        let hkdf = Hkdf::<Sha256>::new(Some(b"opending-webhook-secret-key-v1"), trimmed.as_bytes());
        let mut key = [0u8; 32];
        hkdf.expand(b"aes-256-gcm", &mut key)
            .expect("32-byte HKDF-SHA256 output is always valid");
        Self { key }
    }

    /// Loads [`SecretCipher`] from `OPENDING_SECRET_KEY`, using an ephemeral in-memory key when unset.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_lookup_with_fallback_dir(|k| std::env::var(k).ok(), None)
    }

    /// Loads [`SecretCipher`] from `OPENDING_SECRET_KEY`; when unset and `fallback_key_dir` is
    /// `Some(dir)`, loads or creates a persistent `0o600` 32-byte key file inside `dir` so
    /// encrypted webhook secrets survive server restarts.
    #[must_use]
    pub fn from_env_with_fallback_dir(fallback_key_dir: Option<&Path>) -> Self {
        Self::from_lookup_with_fallback_dir(|k| std::env::var(k).ok(), fallback_key_dir)
    }

    /// Loads [`SecretCipher`] using a custom lookup closure without disk persistence (for tests).
    #[must_use]
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        Self::from_lookup_with_fallback_dir(lookup, None)
    }

    /// Loads [`SecretCipher`] using a custom lookup closure and optional persistent `0o600` key directory.
    #[must_use]
    pub fn from_lookup_with_fallback_dir<F>(lookup: F, fallback_key_dir: Option<&Path>) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        if let Some(mut raw) = lookup(SECRET_KEY_ENV) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let cipher = Self::from_passphrase_or_key(trimmed);
                raw.zeroize();
                return cipher;
            }
            raw.zeroize();
        }

        if let Some(dir) = fallback_key_dir {
            let key_path = dir.join(FALLBACK_WEBHOOK_SECRET_KEY_FILENAME);
            match load_or_create_persisted_key(&key_path) {
                Ok(key) => {
                    tracing::warn!(
                        env_var = SECRET_KEY_ENV,
                        key_file = %key_path.display(),
                        "OPENDING_SECRET_KEY is not set; using persisted 0600 fallback key file for webhook secrets"
                    );
                    return Self { key };
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        key_file = %key_path.display(),
                        "failed to load/create persisted fallback webhook secret key; falling back to ephemeral key"
                    );
                }
            }
        }

        tracing::warn!(
            env_var = SECRET_KEY_ENV,
            "OPENDING_SECRET_KEY is not set; using ephemeral in-memory AES-256-GCM key for webhook secrets"
        );
        let mut key = [0u8; 32];
        OsRng.fill_bytes(&mut key);
        Self { key }
    }

    /// Encrypts a plaintext webhook signing secret with AES-256-GCM and a fresh random 96-bit nonce.
    ///
    /// `aad` binds the ciphertext to its owning webhook identifier so rows cannot be swapped.
    #[must_use]
    pub fn encrypt_secret(&self, plaintext: &str, aad: &[u8]) -> String {
        let mut nonce = [0u8; NONCE_LEN];
        OsRng.fill_bytes(&mut nonce);
        self.encrypt_secret_with_nonce(plaintext, aad, &nonce)
    }

    /// Deterministic AES-256-GCM secret encryption with caller-supplied 96-bit nonce (for tests).
    #[must_use]
    pub fn encrypt_secret_with_nonce(
        &self,
        plaintext: &str,
        aad: &[u8],
        nonce: &[u8; NONCE_LEN],
    ) -> String {
        let ct_and_tag = aes256_gcm_encrypt(&self.key, nonce, aad, plaintext.as_bytes());
        let mut combined = Vec::with_capacity(NONCE_LEN + ct_and_tag.len());
        combined.extend_from_slice(nonce);
        combined.extend_from_slice(&ct_and_tag);
        format!("{ENCRYPTED_PREFIX}{}", URL_SAFE_NO_PAD.encode(combined))
    }

    /// Decrypts a stored `enc:v1:...` secret value and authenticates its 128-bit GCM tag.
    pub fn decrypt_secret(&self, stored: &str, aad: &[u8]) -> Result<String, WebhookCryptoError> {
        let encoded = stored.strip_prefix(ENCRYPTED_PREFIX).ok_or_else(|| {
            WebhookCryptoError::MalformedCiphertext("missing enc:v1: prefix".to_string())
        })?;
        let combined = URL_SAFE_NO_PAD.decode(encoded).map_err(|err| {
            WebhookCryptoError::MalformedCiphertext(format!("invalid base64url: {err}"))
        })?;
        if combined.len() < NONCE_LEN + TAG_LEN {
            return Err(WebhookCryptoError::MalformedCiphertext(
                "ciphertext shorter than nonce + tag".to_string(),
            ));
        }
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&combined[..NONCE_LEN]);
        let plaintext = aes256_gcm_decrypt(&self.key, &nonce, aad, &combined[NONCE_LEN..])?;
        String::from_utf8(plaintext).map_err(|_| WebhookCryptoError::InvalidUtf8)
    }
}

fn load_or_create_persisted_key(key_path: &Path) -> Result<[u8; 32], std::io::Error> {
    if key_path.exists() {
        set_unix_permissions(key_path, 0o600);
        let mut raw = std::fs::read_to_string(key_path)?;
        let decoded = URL_SAFE_NO_PAD.decode(raw.trim()).ok();
        raw.zeroize();
        if let Some(mut bytes) = decoded
            && bytes.len() == 32
        {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            bytes.zeroize();
            return Ok(key);
        }
    }

    if let Some(parent) = key_path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        std::fs::create_dir_all(parent)?;
        set_unix_permissions(parent, 0o700);
    }

    let mut key = [0u8; 32];
    OsRng.fill_bytes(&mut key);
    let mut encoded = URL_SAFE_NO_PAD.encode(key);
    let write_res = write_secret_file_0600(key_path, encoded.as_bytes());
    encoded.zeroize();

    if let Err(err) = write_res {
        key.zeroize();
        return Err(err);
    }

    Ok(key)
}

fn write_secret_file_0600(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    use std::io::Write;
    let tmp_path: PathBuf = path.with_extension("key.tmp");

    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)?
    };
    #[cfg(not(unix))]
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp_path)?;

    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    set_unix_permissions(&tmp_path, 0o600);
    std::fs::rename(&tmp_path, path)?;
    set_unix_permissions(path, 0o600);
    Ok(())
}

#[cfg(unix)]
fn set_unix_permissions(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_unix_permissions(_path: &Path, _mode: u32) {}

/// Generates a new cryptographically random webhook signing secret (`whsec_<base64url(32 bytes)>`).
#[must_use]
pub fn generate_webhook_secret() -> String {
    let mut bytes = [0u8; WEBHOOK_SECRET_RANDOM_BYTES];
    OsRng.fill_bytes(&mut bytes);
    format!("{WEBHOOK_SECRET_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
}

/// Computes `sha256=<hex(hmac_sha256(secret, "{timestamp_secs}.{raw_body}"))>`.
#[must_use]
pub fn sign_payload(secret: &str, timestamp_secs: i64, raw_body: &[u8]) -> String {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(secret.as_bytes())
        .expect("HMAC-SHA256 accepts any key length");
    mac.update(timestamp_secs.to_string().as_bytes());
    mac.update(b".");
    mac.update(raw_body);
    let digest = mac.finalize().into_bytes();
    format!("sha256={}", hex::encode(digest))
}

/// Verifies `X-OpenDing-Signature-256` against `"{timestamp_secs}.{raw_body}"` in constant time.
#[must_use]
pub fn verify_signature(
    secret: &str,
    timestamp_secs: i64,
    raw_body: &[u8],
    signature_header: &str,
) -> bool {
    let expected = sign_payload(secret, timestamp_secs, raw_body);
    let expected_bytes = expected.as_bytes();
    let actual_bytes = signature_header.trim().as_bytes();
    if expected_bytes.len() != actual_bytes.len() {
        return false;
    }
    bool::from(expected_bytes.ct_eq(actual_bytes))
}

/// Pure-Rust NIST SP 800-38D AES-256-GCM authenticated encryption (96-bit nonce, 128-bit tag).
///
/// Returns `ciphertext || tag (16 bytes)`.
#[must_use]
pub fn aes256_gcm_encrypt(
    key: &[u8; 32],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    plaintext: &[u8],
) -> Vec<u8> {
    let cipher = Aes256::new(key.into());

    // H = AES_K(0^128)
    let mut h_block = aes::Block::default();
    cipher.encrypt_block(&mut h_block);
    let h = u128::from_be_bytes(h_block.into());

    // J0 = nonce || 0x00000001
    let mut j0 = [0u8; 16];
    j0[..NONCE_LEN].copy_from_slice(nonce);
    j0[15] = 1;

    // CTR encryption starting from inc32(J0)
    let mut ctr = j0;
    let mut ciphertext = Vec::with_capacity(plaintext.len() + TAG_LEN);
    for chunk in plaintext.chunks(16) {
        inc32(&mut ctr);
        let mut ks = aes::Block::from(ctr);
        cipher.encrypt_block(&mut ks);
        for (p, k) in chunk.iter().zip(ks.iter()) {
            ciphertext.push(p ^ k);
        }
    }

    // S = GHASH_H(aad || pad || ciphertext || pad || len(aad)_64 || len(ciphertext)_64)
    let s = ghash(h, aad, &ciphertext);

    // Tag = S XOR AES_K(J0)
    let mut e_j0 = aes::Block::from(j0);
    cipher.encrypt_block(&mut e_j0);
    let tag_u128 = s ^ u128::from_be_bytes(e_j0.into());
    ciphertext.extend_from_slice(&tag_u128.to_be_bytes());
    ciphertext
}

/// Pure-Rust NIST SP 800-38D AES-256-GCM authenticated decryption (96-bit nonce, 128-bit tag).
///
/// Verifies the authentication tag in constant time BEFORE returning decrypted plaintext.
pub fn aes256_gcm_decrypt(
    key: &[u8; 32],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Result<Vec<u8>, WebhookCryptoError> {
    if ciphertext_and_tag.len() < TAG_LEN {
        return Err(WebhookCryptoError::MalformedCiphertext(
            "missing 16-byte authentication tag".to_string(),
        ));
    }

    let split_idx = ciphertext_and_tag.len() - TAG_LEN;
    let ciphertext = &ciphertext_and_tag[..split_idx];
    let provided_tag = &ciphertext_and_tag[split_idx..];

    let cipher = Aes256::new(key.into());

    // H = AES_K(0^128)
    let mut h_block = aes::Block::default();
    cipher.encrypt_block(&mut h_block);
    let h = u128::from_be_bytes(h_block.into());

    // J0 = nonce || 0x00000001
    let mut j0 = [0u8; 16];
    j0[..NONCE_LEN].copy_from_slice(nonce);
    j0[15] = 1;

    // Verify Tag = GHASH_H(aad, ciphertext) XOR AES_K(J0) in constant time.
    let s = ghash(h, aad, ciphertext);
    let mut e_j0 = aes::Block::from(j0);
    cipher.encrypt_block(&mut e_j0);
    let expected_tag = (s ^ u128::from_be_bytes(e_j0.into())).to_be_bytes();
    if !bool::from(expected_tag.ct_eq(provided_tag)) {
        return Err(WebhookCryptoError::AuthenticationFailed);
    }

    // CTR decryption starting from inc32(J0).
    let mut ctr = j0;
    let mut plaintext = Vec::with_capacity(ciphertext.len());
    for chunk in ciphertext.chunks(16) {
        inc32(&mut ctr);
        let mut ks = aes::Block::from(ctr);
        cipher.encrypt_block(&mut ks);
        for (c, k) in chunk.iter().zip(ks.iter()) {
            plaintext.push(c ^ k);
        }
    }

    Ok(plaintext)
}

fn inc32(block: &mut [u8; 16]) {
    let ctr = u32::from_be_bytes([block[12], block[13], block[14], block[15]]).wrapping_add(1);
    block[12..16].copy_from_slice(&ctr.to_be_bytes());
}

fn ghash(h: u128, aad: &[u8], ciphertext: &[u8]) -> u128 {
    let mut x = 0u128;

    for chunk in aad.chunks(16) {
        let mut block = [0u8; 16];
        block[..chunk.len()].copy_from_slice(chunk);
        x = gf128_mul(x ^ u128::from_be_bytes(block), h);
    }

    for chunk in ciphertext.chunks(16) {
        let mut block = [0u8; 16];
        block[..chunk.len()].copy_from_slice(chunk);
        x = gf128_mul(x ^ u128::from_be_bytes(block), h);
    }

    let aad_bits = (aad.len() as u64).wrapping_mul(8);
    let ct_bits = (ciphertext.len() as u64).wrapping_mul(8);
    let mut len_block = [0u8; 16];
    len_block[..8].copy_from_slice(&aad_bits.to_be_bytes());
    len_block[8..16].copy_from_slice(&ct_bits.to_be_bytes());
    gf128_mul(x ^ u128::from_be_bytes(len_block), h)
}

/// Multiplication in GF(2^128) per NIST SP 800-38D Algorithm 1.
fn gf128_mul(x: u128, y: u128) -> u128 {
    const R: u128 = 0xe100_0000_0000_0000_0000_0000_0000_0000;
    let mut z = 0u128;
    let mut v = y;
    for i in 0..128 {
        if ((x >> (127 - i)) & 1) == 1 {
            z ^= v;
        }
        let lsb = v & 1;
        v >>= 1;
        if lsb == 1 {
            v ^= R;
        }
    }
    z
}
