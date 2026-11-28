//! Gzip compression, optional AES-256-GCM at-rest framing (`ODBK\x01`), HKDF-SHA256 key
//! derivation with zeroization, and SHA-256 checksum helpers for OpenDing backups.

use std::fmt;
use std::io::{Read, Write};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use hkdf::Hkdf;
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::{Digest, Sha256};
use thiserror::Error;
use zeroize::Zeroize;

/// Binary magic + format version header prefixed to AES-256-GCM encrypted backup files.
pub const ENCRYPTED_MAGIC: &[u8; 5] = b"ODBK\x01";

/// Length of the random AES-256-GCM nonce in bytes (96 bits).
const NONCE_LEN: usize = 12;

/// Minimum AES-256-GCM authentication tag size in bytes (128 bits).
const TAG_LEN: usize = 16;

/// HKDF-SHA256 salt separating backup encryption keys from other subsystem keys.
const HKDF_SALT: &[u8] = b"opending-backup-encryption-v1";

/// HKDF-SHA256 info label for deriving the 256-bit AES-GCM content encryption key.
const HKDF_INFO: &[u8] = b"aes-256-gcm-backup-key";

/// Maximum allowed decompressed SQLite backup payload size (512 MiB) to defend against gzip bombs.
pub const MAX_DECOMPRESSED_BACKUP_BYTES: u64 = 512 * 1024 * 1024;

/// Errors produced during backup compression, decompression, encryption, or decryption.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum BackupCryptoError {
    /// Encryption key material was empty.
    #[error("backup encryption key must not be empty")]
    EmptyKey,
    /// HKDF key derivation failed.
    #[error("backup key derivation failed: {0}")]
    KeyDerivation(String),
    /// Encrypted envelope was truncated or missing the `ODBK\x01` magic header.
    #[error("malformed encrypted backup envelope: {0}")]
    MalformedEnvelope(String),
    /// Backup artifact is encrypted (`ODBK\x01`) but no encryption key was provided.
    #[error("backup is encrypted (ODBK\\x01) — set OPENDING_BACKUP_ENCRYPTION_KEY to decrypt")]
    EncryptionKeyRequired,
    /// AES-256-GCM authentication failed (wrong key or tampered ciphertext/header).
    #[error("backup authentication failed: invalid encryption key or corrupted ciphertext")]
    AuthenticationFailed,
    /// Gzip compression error.
    #[error("gzip compression failed: {0}")]
    Compression(String),
    /// Gzip decompression error.
    #[error("gzip decompression failed: {0}")]
    Decompression(String),
}

/// Derived 256-bit AES-GCM backup cipher that zeroizes key material on drop.
#[derive(Clone)]
pub struct BackupCipher {
    key_bytes: [u8; 32],
}

impl Drop for BackupCipher {
    fn drop(&mut self) {
        self.key_bytes.zeroize();
    }
}

impl fmt::Debug for BackupCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackupCipher")
            .field("key_bytes", &"[REDACTED]")
            .finish()
    }
}

impl BackupCipher {
    /// Derives an AES-256-GCM cipher from arbitrary non-empty secret key bytes via HKDF-SHA256.
    pub fn from_secret_key(secret_key: &[u8]) -> Result<Self, BackupCryptoError> {
        if secret_key.is_empty() {
            return Err(BackupCryptoError::EmptyKey);
        }
        let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), secret_key);
        let mut key_bytes = [0u8; 32];
        hk.expand(HKDF_INFO, &mut key_bytes)
            .map_err(|err| BackupCryptoError::KeyDerivation(err.to_string()))?;
        Ok(Self { key_bytes })
    }

    /// Encrypts `plaintext` into the authenticated `ODBK\x01 || nonce(12) || ciphertext+tag` framing.
    pub fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, BackupCryptoError> {
        let mut nonce_bytes = [0u8; NONCE_LEN];
        OsRng.fill_bytes(&mut nonce_bytes);

        let key = Key::<Aes256Gcm>::from_slice(&self.key_bytes);
        let cipher = Aes256Gcm::new(key);
        let nonce = Nonce::from_slice(&nonce_bytes);

        let ciphertext = cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext,
                    aad: ENCRYPTED_MAGIC,
                },
            )
            .map_err(|_| BackupCryptoError::AuthenticationFailed)?;

        let mut out = Vec::with_capacity(ENCRYPTED_MAGIC.len() + NONCE_LEN + ciphertext.len());
        out.extend_from_slice(ENCRYPTED_MAGIC);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    /// Decrypts and authenticates an `ODBK\x01 || nonce(12) || ciphertext+tag` backup envelope.
    pub fn decrypt(&self, envelope: &[u8]) -> Result<Vec<u8>, BackupCryptoError> {
        let min_len = ENCRYPTED_MAGIC.len() + NONCE_LEN + TAG_LEN;
        if envelope.len() < min_len {
            return Err(BackupCryptoError::MalformedEnvelope(format!(
                "expected at least {min_len} bytes, got {}",
                envelope.len()
            )));
        }
        if !envelope.starts_with(ENCRYPTED_MAGIC) {
            return Err(BackupCryptoError::MalformedEnvelope(
                "missing ODBK\\x01 magic header".to_string(),
            ));
        }

        let nonce_start = ENCRYPTED_MAGIC.len();
        let ct_start = nonce_start + NONCE_LEN;
        let nonce = Nonce::from_slice(&envelope[nonce_start..ct_start]);
        let ciphertext = &envelope[ct_start..];

        let key = Key::<Aes256Gcm>::from_slice(&self.key_bytes);
        let cipher = Aes256Gcm::new(key);

        cipher
            .decrypt(
                nonce,
                Payload {
                    msg: ciphertext,
                    aad: ENCRYPTED_MAGIC,
                },
            )
            .map_err(|_| BackupCryptoError::AuthenticationFailed)
    }
}

/// Returns `true` when `bytes` begins with the `ODBK\x01` encrypted backup magic header.
#[must_use]
pub fn is_encrypted(bytes: &[u8]) -> bool {
    bytes.starts_with(ENCRYPTED_MAGIC)
}

/// Returns `true` when `bytes` begins with the standard RFC 1952 gzip magic bytes (`0x1f 0x8b`).
#[must_use]
pub fn is_gzip(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b
}

/// Compresses raw SQLite bytes with gzip.
pub fn gzip_compress(raw: &[u8]) -> Result<Vec<u8>, BackupCryptoError> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(raw)
        .map_err(|err| BackupCryptoError::Compression(err.to_string()))?;
    encoder
        .finish()
        .map_err(|err| BackupCryptoError::Compression(err.to_string()))
}

/// Decompresses gzip-compressed backup bytes with the default [`MAX_DECOMPRESSED_BACKUP_BYTES`] cap.
pub fn gzip_decompress(compressed: &[u8]) -> Result<Vec<u8>, BackupCryptoError> {
    gzip_decompress_with_limit(compressed, MAX_DECOMPRESSED_BACKUP_BYTES)
}

/// Decompresses gzip-compressed backup bytes, failing if output exceeds `max_bytes`.
pub fn gzip_decompress_with_limit(
    compressed: &[u8],
    max_bytes: u64,
) -> Result<Vec<u8>, BackupCryptoError> {
    if !is_gzip(compressed) {
        return Err(BackupCryptoError::Decompression(
            "missing gzip header bytes (0x1f 0x8b)".to_string(),
        ));
    }
    let decoder = GzDecoder::new(compressed);
    let mut limited = decoder.take(max_bytes.saturating_add(1));
    let mut out = Vec::new();
    limited
        .read_to_end(&mut out)
        .map_err(|err| BackupCryptoError::Decompression(err.to_string()))?;
    if (out.len() as u64) > max_bytes {
        out.zeroize();
        return Err(BackupCryptoError::Decompression(format!(
            "decompressed backup exceeds maximum allowed size of {max_bytes} bytes"
        )));
    }
    Ok(out)
}

/// Encodes raw SQLite snapshot bytes: gzip compress, then optionally wrap in `ODBK\x01` AES-256-GCM.
pub fn encode_backup(
    raw_sqlite: &[u8],
    cipher: Option<&BackupCipher>,
) -> Result<Vec<u8>, BackupCryptoError> {
    let compressed = gzip_compress(raw_sqlite)?;
    match cipher {
        Some(c) => c.encrypt(&compressed),
        None => Ok(compressed),
    }
}

/// Decodes a backup artifact: decrypts if `ODBK\x01` header is present, then gzip-decompresses.
pub fn decode_backup(
    artifact: &[u8],
    cipher: Option<&BackupCipher>,
) -> Result<(Vec<u8>, bool), BackupCryptoError> {
    if is_encrypted(artifact) {
        let Some(c) = cipher else {
            return Err(BackupCryptoError::EncryptionKeyRequired);
        };
        let mut decrypted = c.decrypt(artifact)?;
        let raw = gzip_decompress(&decrypted);
        decrypted.zeroize();
        Ok((raw?, true))
    } else {
        let raw = gzip_decompress(artifact)?;
        Ok((raw, false))
    }
}

/// Computes the lowercase hex-encoded SHA-256 digest of `data`.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}
