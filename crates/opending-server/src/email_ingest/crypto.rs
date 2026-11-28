//! AES-256-GCM encryption at rest (HKDF-SHA256 key derivation from `OPENDING_SECRET_KEY`),
//! webhook slug generation & constant-time SHA-256 verification, and HMAC-SHA256 webhook signing.

use std::fmt;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use zeroize::Zeroize;

use crate::auth::crypto::{constant_time_str_eq, generate_random_token, sha256_hex};
use crate::email_ingest::dedup::set_restrictive_unix_permissions;
use crate::email_ingest::error::EmailIngestError;

/// Default filename for the persisted fallback secret key when `OPENDING_SECRET_KEY` is unset.
const FALLBACK_SECRET_KEY_FILENAME: &str = ".opending_email_secret.key";

/// Environment variable holding the master secret key used for HKDF-SHA256 key derivation.
pub const OPENDING_SECRET_KEY_ENV: &str = "OPENDING_SECRET_KEY";

/// Optional HTTP header carrying an HMAC-SHA256 signature over the raw inbound webhook body.
pub const EMAIL_WEBHOOK_SIGNATURE_HEADER: &str = "x-opending-email-signature";

/// Prefix for generated inbound webhook secret slugs.
pub const EMAIL_SLUG_PREFIX: &str = "od_eml_";

/// Number of random bytes in a generated webhook secret slug (192 bits of entropy).
const WEBHOOK_SLUG_RANDOM_BYTES: usize = 24;

/// Number of random bytes in an optional HMAC webhook signing secret (256 bits).
const WEBHOOK_SECRET_RANDOM_BYTES: usize = 32;

/// Prefix marking version-1 AES-256-GCM ciphertexts (`v1:<base64url(nonce || ciphertext)>`).
const CIPHERTEXT_VERSION_PREFIX: &str = "v1:";

/// AES-256-GCM 96-bit nonce length in bytes.
const GCM_NONCE_LEN: usize = 12;

/// HKDF salt scoping key derivation strictly to email-ingest credential storage.
const HKDF_SALT: &[u8] = b"opending-email-ingest-v1";

/// HKDF info context string for the AES-256-GCM credential encryption key.
const HKDF_INFO: &[u8] = b"aes-256-gcm-credential-key";

type HmacSha256 = Hmac<Sha256>;

/// AES-256-GCM credential cipher derived via HKDF-SHA256 from `OPENDING_SECRET_KEY`.
pub struct EmailCrypto {
    key_bytes: [u8; 32],
}

impl Clone for EmailCrypto {
    fn clone(&self) -> Self {
        Self {
            key_bytes: self.key_bytes,
        }
    }
}

impl Drop for EmailCrypto {
    fn drop(&mut self) {
        self.key_bytes.zeroize();
    }
}

impl fmt::Debug for EmailCrypto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmailCrypto")
            .field("key_bytes", &"[REDACTED]")
            .finish()
    }
}

impl EmailCrypto {
    /// Derives a 256-bit AES-GCM key from master secret material using HKDF-SHA256.
    pub fn from_secret_key(secret_key: &[u8]) -> Result<Self, EmailIngestError> {
        if secret_key.is_empty() {
            return Err(EmailIngestError::Crypto(
                "master secret key must not be empty".to_string(),
            ));
        }
        let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), secret_key);
        let mut key_bytes = [0u8; 32];
        hk.expand(HKDF_INFO, &mut key_bytes)
            .map_err(|err| EmailIngestError::Crypto(format!("HKDF expansion failed: {err}")))?;
        Ok(Self { key_bytes })
    }

    /// Loads `OPENDING_SECRET_KEY` from the process environment and derives the AES-256-GCM key.
    ///
    /// When `OPENDING_SECRET_KEY` is unset and `fallback_key_dir` is `Some(dir)`, loads or
    /// generates a stable `0o600` key file in `dir` so encrypted IMAP/HMAC credentials remain
    /// decryptable across server restarts. Falls back to an ephemeral CSPRNG key only when
    /// `fallback_key_dir` is `None` (in-memory/test mode).
    #[must_use]
    pub fn from_env_with_fallback_dir(fallback_key_dir: Option<&Path>) -> Self {
        Self::from_lookup_with_fallback_dir(|k| std::env::var(k).ok(), fallback_key_dir)
    }

    /// Loads `OPENDING_SECRET_KEY` from the process environment without disk persistence.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_lookup_with_fallback_dir(|k| std::env::var(k).ok(), None)
    }

    /// Loads the secret key via a custom lookup function (for deterministic tests).
    #[must_use]
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        Self::from_lookup_with_fallback_dir(lookup, None)
    }

    /// Loads the secret key via a custom lookup function with an optional persistent `0o600` key file directory.
    #[must_use]
    pub fn from_lookup_with_fallback_dir<F>(lookup: F, fallback_key_dir: Option<&Path>) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        if let Some(mut raw_secret) = lookup(OPENDING_SECRET_KEY_ENV) {
            let trimmed = raw_secret.trim();
            if !trimmed.is_empty() {
                let derived = Self::from_secret_key(trimmed.as_bytes());
                raw_secret.zeroize();
                if let Ok(crypto) = derived {
                    return crypto;
                }
            } else {
                raw_secret.zeroize();
            }
        }

        if let Some(dir) = fallback_key_dir {
            let key_path = dir.join(FALLBACK_SECRET_KEY_FILENAME);
            match load_or_create_persisted_key(&key_path) {
                Ok(mut key_material) => {
                    tracing::warn!(
                        env_var = OPENDING_SECRET_KEY_ENV,
                        key_file = %key_path.display(),
                        "OPENDING_SECRET_KEY is not set; using persisted 0600 fallback key file"
                    );
                    let crypto = Self::from_secret_key(&key_material)
                        .expect("32-byte persisted key always derives a valid HKDF key");
                    key_material.zeroize();
                    return crypto;
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        key_file = %key_path.display(),
                        "failed to load/create persisted fallback email secret key; falling back to ephemeral key"
                    );
                }
            }
        }

        tracing::warn!(
            env_var = OPENDING_SECRET_KEY_ENV,
            "OPENDING_SECRET_KEY is not set; using ephemeral key for email credential encryption"
        );
        let mut ephemeral = [0u8; 32];
        OsRng.fill_bytes(&mut ephemeral);
        let crypto = Self::from_secret_key(&ephemeral)
            .expect("32-byte ephemeral secret always derives a valid HKDF key");
        ephemeral.zeroize();
        crypto
    }

    /// Encrypts `plaintext` with AES-256-GCM using a fresh CSPRNG 96-bit nonce.
    ///
    /// Returns an opaque versioned string `v1:<base64url(nonce || ciphertext_and_tag)>`.
    pub fn encrypt_secret(&self, plaintext: &str) -> Result<String, EmailIngestError> {
        let key = Key::<Aes256Gcm>::from_slice(&self.key_bytes);
        let cipher = Aes256Gcm::new(key);

        let mut nonce_bytes = [0u8; GCM_NONCE_LEN];
        OsRng.fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);

        let ciphertext = cipher.encrypt(nonce, plaintext.as_bytes()).map_err(|err| {
            EmailIngestError::Crypto(format!("AES-256-GCM encrypt failed: {err}"))
        })?;

        let mut combined = Vec::with_capacity(GCM_NONCE_LEN + ciphertext.len());
        combined.extend_from_slice(&nonce_bytes);
        combined.extend_from_slice(&ciphertext);

        Ok(format!(
            "{CIPHERTEXT_VERSION_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(combined)
        ))
    }

    /// Decrypts and authenticates an AES-256-GCM ciphertext produced by [`Self::encrypt_secret`].
    pub fn decrypt_secret(&self, encoded: &str) -> Result<String, EmailIngestError> {
        let payload = encoded
            .strip_prefix(CIPHERTEXT_VERSION_PREFIX)
            .ok_or_else(|| {
                EmailIngestError::Crypto("unsupported encrypted secret format".to_string())
            })?;

        let raw = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|err| EmailIngestError::Crypto(format!("invalid base64 payload: {err}")))?;

        if raw.len() <= GCM_NONCE_LEN {
            return Err(EmailIngestError::Crypto(
                "encrypted secret payload truncated".to_string(),
            ));
        }

        let (nonce_bytes, ciphertext) = raw.split_at(GCM_NONCE_LEN);
        let key = Key::<Aes256Gcm>::from_slice(&self.key_bytes);
        let cipher = Aes256Gcm::new(key);
        let nonce = Nonce::from_slice(nonce_bytes);

        let mut plaintext_bytes = cipher.decrypt(nonce, ciphertext).map_err(|_| {
            EmailIngestError::Crypto("AES-256-GCM authentication failed".to_string())
        })?;

        let plaintext = String::from_utf8(plaintext_bytes.clone()).map_err(|err| {
            plaintext_bytes.zeroize();
            EmailIngestError::Crypto(format!("decrypted secret is not valid UTF-8: {err}"))
        })?;
        plaintext_bytes.zeroize();
        Ok(plaintext)
    }
}

/// Newly generated inbound webhook secret slug (plaintext is redacted in `Debug`).
#[derive(Clone, PartialEq, Eq)]
pub struct GeneratedWebhookSlug {
    /// Full secret slug returned ONCE to the user on creation/rotation.
    pub plaintext: String,
    /// Hex-encoded SHA-256 digest stored in `email_inboxes.address_token_hash`.
    pub hash: String,
    /// Non-secret masked preview safe for `GET` responses (e.g. `od_eml_abcd••••wxyz`).
    pub masked_preview: String,
}

impl fmt::Debug for GeneratedWebhookSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeneratedWebhookSlug")
            .field("plaintext", &"[REDACTED]")
            .field("hash", &self.hash)
            .field("masked_preview", &self.masked_preview)
            .finish()
    }
}

/// Generates a fresh CSPRNG inbound webhook slug (`od_eml_<base64url>`), its SHA-256 hash,
/// and a safe masked preview.
#[must_use]
pub fn generate_webhook_slug() -> GeneratedWebhookSlug {
    let random = generate_random_token(WEBHOOK_SLUG_RANDOM_BYTES);
    let plaintext = format!("{EMAIL_SLUG_PREFIX}{random}");
    let hash = hash_webhook_slug(&plaintext);
    let masked_preview = mask_secret_slug(&plaintext);
    GeneratedWebhookSlug {
        plaintext,
        hash,
        masked_preview,
    }
}

/// Generates a fresh CSPRNG HMAC-SHA256 webhook signing secret.
#[must_use]
pub fn generate_webhook_secret() -> String {
    format!(
        "od_whsec_{}",
        generate_random_token(WEBHOOK_SECRET_RANDOM_BYTES)
    )
}

/// Computes the lowercase hex SHA-256 digest of a webhook secret slug.
#[must_use]
pub fn hash_webhook_slug(slug: &str) -> String {
    sha256_hex(slug.as_bytes())
}

/// Verifies a candidate webhook secret slug against a stored SHA-256 hex hash in constant time.
#[must_use]
pub fn verify_webhook_slug(candidate_slug: &str, expected_hash_hex: &str) -> bool {
    let candidate_hash = hash_webhook_slug(candidate_slug);
    constant_time_str_eq(&candidate_hash, expected_hash_hex)
}

/// Masks a webhook slug for safe display without leaking its secret entropy.
#[must_use]
pub fn mask_secret_slug(slug: &str) -> String {
    let chars: Vec<char> = slug.chars().collect();
    if chars.len() <= 14 {
        return "od_eml_••••".to_string();
    }
    let prefix: String = chars[..11].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}••••{suffix}")
}

/// Computes the lowercase hex HMAC-SHA256 tag over `body` using `secret`.
#[must_use]
pub fn compute_hmac_sha256_hex(secret: &str, body: &[u8]) -> String {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(secret.as_bytes())
        .expect("HMAC accepts keys of any length");
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

/// Verifies an `X-OpenDing-Email-Signature` header (`sha256=<hex>` or raw `<hex>`) in constant time.
#[must_use]
pub fn verify_hmac_sha256_signature(secret: &str, body: &[u8], header_value: &str) -> bool {
    let trimmed = header_value.trim();
    let provided_hex = trimmed
        .strip_prefix("sha256=")
        .or_else(|| trimmed.strip_prefix("SHA256="))
        .unwrap_or(trimmed);

    let Ok(provided_bytes) = hex::decode(provided_hex) else {
        return false;
    };

    let mut mac = <HmacSha256 as Mac>::new_from_slice(secret.as_bytes())
        .expect("HMAC accepts keys of any length");
    mac.update(body);
    let expected = mac.finalize().into_bytes();

    if provided_bytes.len() != expected.len() {
        return false;
    }
    bool::from(provided_bytes.as_slice().ct_eq(expected.as_slice()))
}

fn load_or_create_persisted_key(key_path: &Path) -> Result<Vec<u8>, std::io::Error> {
    if key_path.exists() {
        set_restrictive_unix_permissions(key_path, 0o600);
        let mut raw = std::fs::read_to_string(key_path)?;
        let decoded = URL_SAFE_NO_PAD.decode(raw.trim()).ok();
        raw.zeroize();
        if let Some(bytes) = decoded
            && bytes.len() >= 32
        {
            return Ok(bytes);
        }
    }

    if let Some(parent) = key_path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        std::fs::create_dir_all(parent)?;
        set_restrictive_unix_permissions(parent, 0o700);
    }

    let mut random = [0u8; 32];
    OsRng.fill_bytes(&mut random);
    let mut encoded = URL_SAFE_NO_PAD.encode(random);

    let write_res = write_secret_file_0600(key_path, encoded.as_bytes());
    encoded.zeroize();

    if let Err(err) = write_res {
        random.zeroize();
        return Err(err);
    }

    let out = random.to_vec();
    random.zeroize();
    Ok(out)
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
    std::fs::rename(&tmp_path, path)?;
    set_restrictive_unix_permissions(path, 0o600);
    Ok(())
}
