//! Web Push delivery channel implementing:
//! - RFC 8292 VAPID P-256 ECDSA JWT (`Authorization: vapid t=..., k=...`)
//! - RFC 8291 + RFC 8188 `aes128gcm` payload encryption (pure-Rust AES-128-GCM over `aes` + `hkdf` + `p256::ecdh`)
//! - Automatic removal of expired/dead subscriptions on `410 Gone` or `404 Not Found`

use aes::Aes128;
use aes::cipher::{BlockEncrypt, KeyInit};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hkdf::Hkdf;
use p256::ecdh::diffie_hellman;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::rand_core::{OsRng, RngCore};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use thiserror::Error;
use uuid::Uuid;

use crate::auth::crypto::now_timestamp;
use crate::reminders::channels::ssrf::{SsrfError, SsrfPolicy};
use crate::reminders::channels::{HttpDeliveryConfig, NotificationPayload};
use crate::reminders::store::{PushSubscriptionRecord, ReminderStore, VapidKeypair};

/// Default Web Push record size (`rs` in RFC 8188 header).
const DEFAULT_RECORD_SIZE: u32 = 4096;

/// VAPID JWT expiration lifetime (12 hours, well within RFC 8292's 24h ceiling).
const VAPID_EXP_SECS: i64 = 12 * 3600;

/// Errors returned during Web Push encryption, VAPID signing, or delivery.
#[derive(Debug, Error)]
pub enum WebPushError {
    /// Subscription key material is invalid.
    #[error("invalid push subscription key material: {0}")]
    InvalidKey(String),
    /// Target push endpoint rejected by SSRF policy.
    #[error("push endpoint blocked by SSRF policy: {0}")]
    Ssrf(#[from] SsrfError),
    /// Cryptographic derivation or signing error.
    #[error("web push crypto error: {0}")]
    Crypto(String),
    /// Serialization error.
    #[error("web push serialization error: {0}")]
    Serialization(String),
    /// HTTP transport error.
    #[error("web push transport error: {0}")]
    Http(String),
}

/// Result of attempting Web Push delivery to a single browser subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPushDeliveryResult {
    /// Subscription record ID.
    pub subscription_id: Uuid,
    /// Push service endpoint URL.
    pub endpoint: String,
    /// `true` if push service accepted the message (`2xx`).
    pub ok: bool,
    /// HTTP status code received from push service, if any.
    pub status_code: Option<u16>,
    /// `true` when the subscription was automatically removed after `410 Gone` / `404 Not Found`.
    pub removed_expired: bool,
    /// Optional error detail.
    pub error: Option<String>,
}

/// Validates subscriber `p256dh` (65-byte uncompressed P-256 public key) and `auth` (16-byte secret).
pub fn validate_subscription_keys(
    p256dh_b64: &str,
    auth_b64: &str,
) -> Result<(PublicKey, [u8; 16]), WebPushError> {
    let p256dh_bytes = decode_base64url_flexible(p256dh_b64)
        .map_err(|e| WebPushError::InvalidKey(format!("invalid p256dh base64url: {e}")))?;
    if p256dh_bytes.len() != 65 || p256dh_bytes[0] != 0x04 {
        return Err(WebPushError::InvalidKey(
            "p256dh must be a 65-byte uncompressed P-256 public key".to_string(),
        ));
    }
    let ua_public = PublicKey::from_sec1_bytes(&p256dh_bytes)
        .map_err(|e| WebPushError::InvalidKey(format!("invalid P-256 point in p256dh: {e}")))?;

    let auth_bytes = decode_base64url_flexible(auth_b64)
        .map_err(|e| WebPushError::InvalidKey(format!("invalid auth base64url: {e}")))?;
    let auth: [u8; 16] = auth_bytes.try_into().map_err(|_| {
        WebPushError::InvalidKey("auth secret must be exactly 16 bytes".to_string())
    })?;

    Ok((ua_public, auth))
}

/// Builds an RFC 8292 VAPID `Authorization` header value (`vapid t=<jwt>, k=<pubkey>`).
pub fn build_vapid_authorization(
    endpoint: &str,
    vapid: &VapidKeypair,
    now_epoch_secs: i64,
) -> Result<String, WebPushError> {
    let parsed = url::Url::parse(endpoint)
        .map_err(|e| WebPushError::InvalidKey(format!("invalid endpoint URL: {e}")))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| WebPushError::InvalidKey("endpoint missing host".to_string()))?;
    let aud = match parsed.port() {
        Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
        None => format!("{}://{host}", parsed.scheme()),
    };

    #[derive(Serialize)]
    struct VapidHeader<'a> {
        typ: &'a str,
        alg: &'a str,
    }

    #[derive(Serialize)]
    struct VapidClaims<'a> {
        aud: &'a str,
        exp: i64,
        sub: &'a str,
    }

    let header_json = serde_json::to_vec(&VapidHeader {
        typ: "JWT",
        alg: "ES256",
    })
    .map_err(|e| WebPushError::Serialization(e.to_string()))?;

    let claims_json = serde_json::to_vec(&VapidClaims {
        aud: &aud,
        exp: now_epoch_secs.saturating_add(VAPID_EXP_SECS),
        sub: &vapid.subject,
    })
    .map_err(|e| WebPushError::Serialization(e.to_string()))?;

    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header_json),
        URL_SAFE_NO_PAD.encode(claims_json)
    );

    let secret = vapid
        .secret_key()
        .map_err(|e| WebPushError::Crypto(e.to_string()))?;
    let signing_key = SigningKey::from(&secret);
    let sig: Signature = signing_key.sign(signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
    let jwt = format!("{signing_input}.{sig_b64}");

    Ok(format!("vapid t={jwt}, k={}", vapid.public_key_b64))
}

/// Encrypts `plaintext` for a Web Push subscriber using RFC 8291 + RFC 8188 (`aes128gcm`).
pub fn encrypt_web_push_payload(
    p256dh_b64: &str,
    auth_b64: &str,
    plaintext: &[u8],
) -> Result<Vec<u8>, WebPushError> {
    let (ua_public, auth_secret) = validate_subscription_keys(p256dh_b64, auth_b64)?;
    let as_secret = SecretKey::random(&mut OsRng);
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);

    encrypt_web_push_payload_deterministic(&ua_public, &auth_secret, &as_secret, &salt, plaintext)
}

/// Deterministic RFC 8291 + RFC 8188 (`aes128gcm`) encryption with caller-supplied ephemeral key & salt.
pub fn encrypt_web_push_payload_deterministic(
    ua_public: &PublicKey,
    auth_secret: &[u8; 16],
    as_secret: &SecretKey,
    salt: &[u8; 16],
    plaintext: &[u8],
) -> Result<Vec<u8>, WebPushError> {
    let ua_pub_point = ua_public.to_encoded_point(false);
    let ua_pub_bytes = ua_pub_point.as_bytes();
    let as_pub_point = as_secret.public_key().to_encoded_point(false);
    let as_pub_bytes = as_pub_point.as_bytes();

    if ua_pub_bytes.len() != 65 || as_pub_bytes.len() != 65 {
        return Err(WebPushError::Crypto(
            "expected 65-byte uncompressed P-256 public keys".to_string(),
        ));
    }

    // 1. ECDH shared secret (32 bytes).
    let shared = diffie_hellman(as_secret.to_nonzero_scalar(), ua_public.as_affine());
    let ecdh_secret = shared.raw_secret_bytes();

    // 2. IKM = HKDF-SHA256(salt = auth_secret, ikm = ecdh_secret, info = "WebPush: info\0" || ua_pub || as_pub)
    let mut key_info = Vec::with_capacity(14 + 65 + 65);
    key_info.extend_from_slice(b"WebPush: info\x00");
    key_info.extend_from_slice(ua_pub_bytes);
    key_info.extend_from_slice(as_pub_bytes);

    let hk_ikm = Hkdf::<Sha256>::new(Some(auth_secret), ecdh_secret.as_slice());
    let mut ikm = [0u8; 32];
    hk_ikm
        .expand(&key_info, &mut ikm)
        .map_err(|e| WebPushError::Crypto(format!("HKDF IKM expand failed: {e}")))?;

    // 3. CEK (16 bytes) and Nonce (12 bytes) derived from IKM with random salt.
    let hk_cek = Hkdf::<Sha256>::new(Some(salt), &ikm);
    let mut cek = [0u8; 16];
    hk_cek
        .expand(b"Content-Encoding: aes128gcm\x00", &mut cek)
        .map_err(|e| WebPushError::Crypto(format!("HKDF CEK expand failed: {e}")))?;

    let mut nonce = [0u8; 12];
    hk_cek
        .expand(b"Content-Encoding: nonce\x00", &mut nonce)
        .map_err(|e| WebPushError::Crypto(format!("HKDF nonce expand failed: {e}")))?;

    // 4. RFC 8188 final record plaintext = plaintext || 0x02.
    let mut record_plain = Vec::with_capacity(plaintext.len() + 1);
    record_plain.extend_from_slice(plaintext);
    record_plain.push(0x02);

    let ciphertext_and_tag = aes128_gcm_encrypt(&cek, &nonce, &[], &record_plain);

    // 5. RFC 8188 content coding header: salt (16) || rs (4 BE) || idlen (1 = 65) || keyid (65).
    let mut body = Vec::with_capacity(16 + 4 + 1 + 65 + ciphertext_and_tag.len());
    body.extend_from_slice(salt);
    body.extend_from_slice(&DEFAULT_RECORD_SIZE.to_be_bytes());
    body.push(65u8);
    body.extend_from_slice(as_pub_bytes);
    body.extend_from_slice(&ciphertext_and_tag);

    Ok(body)
}

/// Sends an encrypted Web Push notification to a single subscription, automatically removing
/// the subscription from `store` when the push service returns `410 Gone` or `404 Not Found`.
pub async fn send_web_push(
    client: &Client,
    store: &ReminderStore,
    ssrf: &SsrfPolicy,
    delivery_cfg: HttpDeliveryConfig,
    vapid: &VapidKeypair,
    sub: &PushSubscriptionRecord,
    payload: &NotificationPayload,
) -> WebPushDeliveryResult {
    if let Err(err) = ssrf.validate_url(&sub.endpoint).await {
        return WebPushDeliveryResult {
            subscription_id: sub.id,
            endpoint: sub.endpoint.clone(),
            ok: false,
            status_code: None,
            removed_expired: false,
            error: Some(err.to_string()),
        };
    }

    let json_payload = serde_json::json!({
        "title": payload.title,
        "body": payload.body,
        "reminderId": payload.reminder_id.to_string(),
        "taskId": payload.task_id.to_string(),
        "url": payload.url,
        "tag": payload.reminder_id.to_string(),
        "fireAtUtcMs": payload.fire_at_utc_ms,
        "timezone": payload.timezone,
        "actions": [
            { "action": "open", "title": "Open Task" },
            { "action": "snooze_15m", "title": "Snooze 15m" },
            { "action": "dismiss", "title": "Dismiss" }
        ]
    });

    let plaintext = match serde_json::to_vec(&json_payload) {
        Ok(b) => b,
        Err(err) => {
            return WebPushDeliveryResult {
                subscription_id: sub.id,
                endpoint: sub.endpoint.clone(),
                ok: false,
                status_code: None,
                removed_expired: false,
                error: Some(err.to_string()),
            };
        }
    };

    let encrypted = match encrypt_web_push_payload(&sub.p256dh, &sub.auth, &plaintext) {
        Ok(b) => b,
        Err(err) => {
            return WebPushDeliveryResult {
                subscription_id: sub.id,
                endpoint: sub.endpoint.clone(),
                ok: false,
                status_code: None,
                removed_expired: false,
                error: Some(err.to_string()),
            };
        }
    };

    let now_secs = now_timestamp().0 / 1000;
    let auth_header = match build_vapid_authorization(&sub.endpoint, vapid, now_secs) {
        Ok(h) => h,
        Err(err) => {
            return WebPushDeliveryResult {
                subscription_id: sub.id,
                endpoint: sub.endpoint.clone(),
                ok: false,
                status_code: None,
                removed_expired: false,
                error: Some(err.to_string()),
            };
        }
    };

    match client
        .post(&sub.endpoint)
        .timeout(delivery_cfg.timeout)
        .header("Authorization", auth_header)
        .header("Content-Encoding", "aes128gcm")
        .header("Content-Type", "application/octet-stream")
        .header("TTL", "86400")
        .header("Urgency", "high")
        .body(encrypted)
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status();
            if status.is_success() {
                WebPushDeliveryResult {
                    subscription_id: sub.id,
                    endpoint: sub.endpoint.clone(),
                    ok: true,
                    status_code: Some(status.as_u16()),
                    removed_expired: false,
                    error: None,
                }
            } else if status.as_u16() == 410 || status.as_u16() == 404 {
                let removed = store
                    .delete_push_subscription_by_id(sub.id)
                    .await
                    .unwrap_or(false);
                WebPushDeliveryResult {
                    subscription_id: sub.id,
                    endpoint: sub.endpoint.clone(),
                    ok: false,
                    status_code: Some(status.as_u16()),
                    removed_expired: removed,
                    error: Some(format!(
                        "push subscription expired (HTTP {}); removed={removed}",
                        status.as_u16()
                    )),
                }
            } else {
                WebPushDeliveryResult {
                    subscription_id: sub.id,
                    endpoint: sub.endpoint.clone(),
                    ok: false,
                    status_code: Some(status.as_u16()),
                    removed_expired: false,
                    error: Some(format!("push service returned HTTP {}", status.as_u16())),
                }
            }
        }
        Err(err) => WebPushDeliveryResult {
            subscription_id: sub.id,
            endpoint: sub.endpoint.clone(),
            ok: false,
            status_code: None,
            removed_expired: false,
            error: Some(err.to_string()),
        },
    }
}

/// Pure-Rust NIST SP 800-38D AES-128-GCM authenticated encryption (96-bit nonce, 128-bit tag).
///
/// Returns `ciphertext || tag (16 bytes)`.
#[must_use]
pub fn aes128_gcm_encrypt(
    key: &[u8; 16],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> Vec<u8> {
    let cipher = Aes128::new(key.into());

    // H = AES_K(0^128)
    let mut h_block = aes::Block::default();
    cipher.encrypt_block(&mut h_block);
    let h = u128::from_be_bytes(h_block.into());

    // J0 = nonce || 0x00000001
    let mut j0 = [0u8; 16];
    j0[..12].copy_from_slice(nonce);
    j0[15] = 1;

    // CTR encryption starting from inc32(J0)
    let mut ctr = j0;
    let mut ciphertext = Vec::with_capacity(plaintext.len() + 16);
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

fn decode_base64url_flexible(input: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let trimmed = input.trim().trim_end_matches('=');
    URL_SAFE_NO_PAD.decode(trimmed)
}
