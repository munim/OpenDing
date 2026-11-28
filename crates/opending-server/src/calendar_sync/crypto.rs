//! Pure-Rust NIST SP 800-38D AES-256-GCM authenticated encryption and HKDF-SHA256 key
//! derivation for encrypting CalDAV credentials and secret metadata at rest.

use aes::Aes256;
use aes::cipher::{BlockEncrypt, KeyInit};
use hkdf::Hkdf;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::auth::crypto::generate_random_bytes;

/// Environment variable providing the server secret key used to derive AES-256-GCM keys.
pub const SECRET_KEY_ENV: &str = "OPENDING_SECRET_KEY";

/// Current ciphertext envelope format version (`version[1] || nonce[12] || ciphertext || tag[16]`).
const ENVELOPE_VERSION: u8 = 1;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const MIN_ENVELOPE_LEN: usize = 1 + NONCE_LEN + TAG_LEN;

const HKDF_SALT: &[u8] = b"opending-calendar-sync-salt-v1";
const HKDF_INFO: &[u8] = b"opending:calendar_sync:aes256gcm:v1";

/// Errors returned during AES-256-GCM credential encryption/decryption.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CryptoError {
    /// Ciphertext envelope is malformed or truncated.
    #[error("malformed encrypted credential payload")]
    MalformedPayload,
    /// Unsupported envelope version byte.
    #[error("unsupported encrypted credential version {0}")]
    UnsupportedVersion(u8),
    /// Authentication tag verification failed (wrong key or tampered ciphertext).
    #[error("credential decryption authentication failed")]
    AuthenticationFailed,
    /// Decrypted plaintext was not valid UTF-8.
    #[error("decrypted credential is not valid UTF-8")]
    InvalidUtf8,
}

/// Derives a 256-bit AES-GCM key from an arbitrary secret string using HKDF-SHA256.
#[must_use]
pub fn derive_key_from_secret(secret: &str) -> [u8; 32] {
    let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), secret.as_bytes());
    let mut okm = [0u8; 32];
    hk.expand(HKDF_INFO, &mut okm)
        .expect("32-byte HKDF-SHA256 output is always valid");
    okm
}

/// Reads and derives the AES-256-GCM key from `OPENDING_SECRET_KEY` if set and non-empty.
#[must_use]
pub fn key_from_env() -> Option<[u8; 32]> {
    std::env::var(SECRET_KEY_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| derive_key_from_secret(&s))
}

/// Encrypts a UTF-8 secret with a fresh 96-bit CSPRNG nonce using AES-256-GCM.
///
/// Output format: `0x01 || nonce[12] || ciphertext || tag[16]`.
#[must_use]
pub fn encrypt_secret(key: &[u8; 32], aad: &[u8], plaintext: &str) -> Vec<u8> {
    let nonce = generate_random_bytes::<NONCE_LEN>();
    let ct_and_tag = aes256_gcm_encrypt(key, &nonce, aad, plaintext.as_bytes());
    let mut out = Vec::with_capacity(1 + NONCE_LEN + ct_and_tag.len());
    out.push(ENVELOPE_VERSION);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct_and_tag);
    out
}

/// Decrypts an envelope produced by [`encrypt_secret`] and verifies its 128-bit GCM tag in constant time.
pub fn decrypt_secret(key: &[u8; 32], aad: &[u8], envelope: &[u8]) -> Result<String, CryptoError> {
    if envelope.len() < MIN_ENVELOPE_LEN {
        return Err(CryptoError::MalformedPayload);
    }
    let version = envelope[0];
    if version != ENVELOPE_VERSION {
        return Err(CryptoError::UnsupportedVersion(version));
    }
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&envelope[1..1 + NONCE_LEN]);
    let ct_and_tag = &envelope[1 + NONCE_LEN..];
    let plaintext = aes256_gcm_decrypt(key, &nonce, aad, ct_and_tag)?;
    String::from_utf8(plaintext).map_err(|_| CryptoError::InvalidUtf8)
}

/// Pure-Rust NIST SP 800-38D AES-256-GCM authenticated encryption (96-bit nonce, 128-bit tag).
///
/// Returns `ciphertext || tag (16 bytes)`.
#[must_use]
pub fn aes256_gcm_encrypt(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> Vec<u8> {
    let cipher = Aes256::new(key.into());

    let mut h_block = aes::Block::default();
    cipher.encrypt_block(&mut h_block);
    let h = u128::from_be_bytes(h_block.into());

    let mut j0 = [0u8; 16];
    j0[..12].copy_from_slice(nonce);
    j0[15] = 1;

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

    let s = ghash(h, aad, &ciphertext);
    let mut e_j0 = aes::Block::from(j0);
    cipher.encrypt_block(&mut e_j0);
    let tag_u128 = s ^ u128::from_be_bytes(e_j0.into());
    ciphertext.extend_from_slice(&tag_u128.to_be_bytes());
    ciphertext
}

/// Pure-Rust NIST SP 800-38D AES-256-GCM authenticated decryption.
///
/// Verifies the 128-bit tag in constant time before decrypting.
pub fn aes256_gcm_decrypt(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if ciphertext_and_tag.len() < TAG_LEN {
        return Err(CryptoError::MalformedPayload);
    }
    let (ciphertext, provided_tag) =
        ciphertext_and_tag.split_at(ciphertext_and_tag.len() - TAG_LEN);

    let cipher = Aes256::new(key.into());

    let mut h_block = aes::Block::default();
    cipher.encrypt_block(&mut h_block);
    let h = u128::from_be_bytes(h_block.into());

    let mut j0 = [0u8; 16];
    j0[..12].copy_from_slice(nonce);
    j0[15] = 1;

    let s = ghash(h, aad, ciphertext);
    let mut e_j0 = aes::Block::from(j0);
    cipher.encrypt_block(&mut e_j0);
    let expected_tag = (s ^ u128::from_be_bytes(e_j0.into())).to_be_bytes();

    if !bool::from(expected_tag.ct_eq(provided_tag)) {
        return Err(CryptoError::AuthenticationFailed);
    }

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
