//! Secure OS credential storage for desktop sync tokens.
//!
//! Uses the OS native keychain (`keyring` crate: macOS Keychain, Windows Credential Manager,
//! Linux Secret Service / kernel keyutils) and transparently falls back to an authenticated,
//! encrypted local file (`0600` permissions) when running under headless or minimal Linux
//! environments without a Secret Service daemon.
//!
//! Desktop auth tokens MUST NEVER be stored in plain `localStorage` or unencrypted SQLite.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use directories::ProjectDirs;
use hmac::{Hmac, Mac};
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

/// Default OS keyring service identifier for OpenDing Desktop.
pub const DEFAULT_SERVICE_NAME: &str = "dev.opending.desktop";
/// Canonical account key for the desktop sync bearer/PAT token.
pub const SYNC_TOKEN_ACCOUNT: &str = "sync_access_token";

const FILE_FORMAT_PREFIX: &str = "opending-cred-v1:";
const NONCE_LEN: usize = 16;
const MAC_LEN: usize = 32;
const KEY_LEN: usize = 32;

/// Errors returned by [`CredentialStore`] operations.
#[derive(Debug, Error)]
pub enum CredentialError {
    /// Underlying OS keyring backend is unavailable or denied access.
    #[error("credential store unavailable: {0}")]
    Unavailable(String),
    /// Filesystem read/write or permission error.
    #[error("credential I/O error: {0}")]
    Io(String),
    /// Encryption, decryption, or HMAC integrity check failure.
    #[error("credential crypto/integrity error: {0}")]
    Crypto(String),
}

/// Abstract secure credential store for desktop secrets (e.g. sync access tokens).
pub trait CredentialStore: Send + Sync + fmt::Debug {
    /// Retrieves a stored secret for `account`, or `None` if absent.
    fn get_secret(&self, account: &str) -> Result<Option<String>, CredentialError>;

    /// Stores or overwrites `secret` for `account`.
    fn set_secret(&self, account: &str, secret: &str) -> Result<(), CredentialError>;

    /// Deletes any stored secret for `account` (idempotent if already absent).
    fn delete_secret(&self, account: &str) -> Result<(), CredentialError>;
}

/// Resolves the default encrypted fallback credentials file path next to the local SQLite database.
#[must_use]
pub fn default_credentials_path() -> PathBuf {
    if let Some(project_dirs) = ProjectDirs::from("dev", "opending", "OpenDing") {
        return project_dirs.data_local_dir().join("credentials.enc");
    }
    std::env::temp_dir()
        .join("opending")
        .join("credentials.enc")
}

/// Deterministic in-memory [`CredentialStore`] for unit and integration tests.
#[derive(Debug, Clone, Default)]
pub struct MemoryCredentialStore {
    secrets: Arc<StdMutex<HashMap<String, String>>>,
}

impl MemoryCredentialStore {
    /// Creates a new empty [`MemoryCredentialStore`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn get_secret(&self, account: &str) -> Result<Option<String>, CredentialError> {
        let guard = self
            .secrets
            .lock()
            .map_err(|err| CredentialError::Unavailable(format!("lock poisoned: {err}")))?;
        Ok(guard.get(account).cloned())
    }

    fn set_secret(&self, account: &str, secret: &str) -> Result<(), CredentialError> {
        let mut guard = self
            .secrets
            .lock()
            .map_err(|err| CredentialError::Unavailable(format!("lock poisoned: {err}")))?;
        guard.insert(account.to_string(), secret.to_string());
        Ok(())
    }

    fn delete_secret(&self, account: &str) -> Result<(), CredentialError> {
        let mut guard = self
            .secrets
            .lock()
            .map_err(|err| CredentialError::Unavailable(format!("lock poisoned: {err}")))?;
        guard.remove(account);
        Ok(())
    }
}

/// Authenticated encrypted local file fallback credential store (`0600` permissions on Unix).
///
/// Encrypts credentials with a per-write random 128-bit nonce, SHA-256 CTR stream cipher,
/// and Encrypt-then-MAC `HMAC-SHA256` verified in constant time using a machine-local key
/// persisted at `0600` next to the ciphertext file.
#[derive(Debug, Clone)]
pub struct EncryptedFileCredentialStore {
    path: PathBuf,
    key_path: PathBuf,
    service: String,
    lock: Arc<StdMutex<()>>,
}

impl EncryptedFileCredentialStore {
    /// Creates an [`EncryptedFileCredentialStore`] backed by `path`.
    #[must_use]
    pub fn new(path: impl AsRef<Path>, service: impl Into<String>) -> Self {
        let path = path.as_ref().to_path_buf();
        let key_path = derive_key_path(&path);
        Self {
            path,
            key_path,
            service: service.into(),
            lock: Arc::new(StdMutex::new(())),
        }
    }

    /// Creates an [`EncryptedFileCredentialStore`] at [`default_credentials_path`].
    #[must_use]
    pub fn default_location(service: impl Into<String>) -> Self {
        Self::new(default_credentials_path(), service)
    }

    /// Returns the path of the encrypted credentials file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the path of the machine-local key file.
    #[must_use]
    pub fn key_path(&self) -> &Path {
        &self.key_path
    }

    fn load_or_create_master_key(&self) -> Result<[u8; KEY_LEN], CredentialError> {
        if self.key_path.exists() {
            let raw = fs::read(&self.key_path).map_err(|err| {
                CredentialError::Io(format!(
                    "failed to read key file {}: {err}",
                    self.key_path.display()
                ))
            })?;
            let decoded = BASE64
                .decode(raw.trim_ascii())
                .map_err(|err| CredentialError::Crypto(format!("invalid key encoding: {err}")))?;
            if decoded.len() != KEY_LEN {
                return Err(CredentialError::Crypto(
                    "corrupted machine-local key length".to_string(),
                ));
            }
            let mut key = [0u8; KEY_LEN];
            key.copy_from_slice(&decoded);
            enforce_owner_only_perms(&self.key_path)?;
            return Ok(key);
        }

        let mut key = [0u8; KEY_LEN];
        OsRng.fill_bytes(&mut key);
        let encoded = BASE64.encode(key);
        write_owner_only_atomic(&self.key_path, encoded.as_bytes())?;
        Ok(key)
    }

    fn derive_subkeys(
        &self,
        master: &[u8; KEY_LEN],
    ) -> Result<([u8; 32], [u8; 32]), CredentialError> {
        let mut enc_mac = HmacSha256::new_from_slice(master)
            .map_err(|err| CredentialError::Crypto(err.to_string()))?;
        enc_mac.update(b"opending-cred-v1:enc:");
        enc_mac.update(self.service.as_bytes());
        let enc_key: [u8; 32] = enc_mac.finalize().into_bytes().into();

        let mut auth_mac = HmacSha256::new_from_slice(master)
            .map_err(|err| CredentialError::Crypto(err.to_string()))?;
        auth_mac.update(b"opending-cred-v1:mac:");
        auth_mac.update(self.service.as_bytes());
        let mac_key: [u8; 32] = auth_mac.finalize().into_bytes().into();

        Ok((enc_key, mac_key))
    }

    fn read_map_locked(&self) -> Result<HashMap<String, String>, CredentialError> {
        if !self.path.exists() {
            return Ok(HashMap::new());
        }
        let raw = fs::read_to_string(&self.path).map_err(|err| {
            CredentialError::Io(format!(
                "failed to read credentials file {}: {err}",
                self.path.display()
            ))
        })?;
        let trimmed = raw.trim();
        let Some(b64) = trimmed.strip_prefix(FILE_FORMAT_PREFIX) else {
            return Err(CredentialError::Crypto(
                "unrecognized credentials file header".to_string(),
            ));
        };
        let payload = BASE64.decode(b64).map_err(|err| {
            CredentialError::Crypto(format!("invalid credentials base64 payload: {err}"))
        })?;
        if payload.len() < NONCE_LEN + MAC_LEN {
            return Err(CredentialError::Crypto(
                "truncated credentials payload".to_string(),
            ));
        }

        let master = self.load_or_create_master_key()?;
        let (enc_key, mac_key) = self.derive_subkeys(&master)?;

        let nonce = &payload[..NONCE_LEN];
        let mac_offset = payload.len() - MAC_LEN;
        let ciphertext = &payload[NONCE_LEN..mac_offset];
        let stored_mac = &payload[mac_offset..];

        let mut mac = HmacSha256::new_from_slice(&mac_key)
            .map_err(|err| CredentialError::Crypto(err.to_string()))?;
        mac.update(FILE_FORMAT_PREFIX.as_bytes());
        mac.update(nonce);
        mac.update(ciphertext);
        let expected_mac = mac.finalize().into_bytes();

        if !bool::from(expected_mac.as_slice().ct_eq(stored_mac)) {
            return Err(CredentialError::Crypto(
                "credentials file integrity check failed".to_string(),
            ));
        }

        let plaintext = xor_sha256_ctr(&enc_key, nonce, ciphertext);
        serde_json::from_slice(&plaintext).map_err(|err| {
            CredentialError::Crypto(format!("failed to decode credentials map: {err}"))
        })
    }

    fn write_map_locked(&self, map: &HashMap<String, String>) -> Result<(), CredentialError> {
        let master = self.load_or_create_master_key()?;
        let (enc_key, mac_key) = self.derive_subkeys(&master)?;

        let plaintext = serde_json::to_vec(map).map_err(|err| {
            CredentialError::Crypto(format!("failed to encode credentials: {err}"))
        })?;
        let mut nonce = [0u8; NONCE_LEN];
        OsRng.fill_bytes(&mut nonce);

        let ciphertext = xor_sha256_ctr(&enc_key, &nonce, &plaintext);

        let mut mac = HmacSha256::new_from_slice(&mac_key)
            .map_err(|err| CredentialError::Crypto(err.to_string()))?;
        mac.update(FILE_FORMAT_PREFIX.as_bytes());
        mac.update(&nonce);
        mac.update(&ciphertext);
        let tag = mac.finalize().into_bytes();

        let mut blob = Vec::with_capacity(NONCE_LEN + ciphertext.len() + MAC_LEN);
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ciphertext);
        blob.extend_from_slice(&tag);

        let encoded = format!("{FILE_FORMAT_PREFIX}{}\n", BASE64.encode(blob));
        write_owner_only_atomic(&self.path, encoded.as_bytes())
    }
}

impl CredentialStore for EncryptedFileCredentialStore {
    fn get_secret(&self, account: &str) -> Result<Option<String>, CredentialError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|err| CredentialError::Unavailable(format!("lock poisoned: {err}")))?;
        let map = self.read_map_locked()?;
        Ok(map.get(account).cloned())
    }

    fn set_secret(&self, account: &str, secret: &str) -> Result<(), CredentialError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|err| CredentialError::Unavailable(format!("lock poisoned: {err}")))?;
        let mut map = self.read_map_locked()?;
        map.insert(account.to_string(), secret.to_string());
        self.write_map_locked(&map)
    }

    fn delete_secret(&self, account: &str) -> Result<(), CredentialError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|err| CredentialError::Unavailable(format!("lock poisoned: {err}")))?;
        if !self.path.exists() {
            return Ok(());
        }
        let mut map = self.read_map_locked()?;
        if map.remove(account).is_some() {
            self.write_map_locked(&map)?;
        }
        Ok(())
    }
}

/// OS native keyring credential store with encrypted local file (`0600`) fallback.
pub struct KeyringCredentialStore {
    service: String,
    fallback: EncryptedFileCredentialStore,
    use_fallback: AtomicBool,
}

impl fmt::Debug for KeyringCredentialStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyringCredentialStore")
            .field("service", &self.service)
            .field("fallback", &self.fallback)
            .field("use_fallback", &self.use_fallback.load(Ordering::Relaxed))
            .finish()
    }
}

impl KeyringCredentialStore {
    /// Creates a [`KeyringCredentialStore`] using the default OpenDing service name and fallback path.
    #[must_use]
    pub fn new_default() -> Self {
        Self::with_fallback(
            DEFAULT_SERVICE_NAME,
            EncryptedFileCredentialStore::default_location(DEFAULT_SERVICE_NAME),
        )
    }

    /// Creates a [`KeyringCredentialStore`] with an explicit service name and fallback file store.
    #[must_use]
    pub fn with_fallback(
        service: impl Into<String>,
        fallback: EncryptedFileCredentialStore,
    ) -> Self {
        Self {
            service: service.into(),
            fallback,
            use_fallback: AtomicBool::new(false),
        }
    }

    /// Creates a [`KeyringCredentialStore`] forced into encrypted-file fallback mode
    /// (useful for headless environments and deterministic tests).
    #[must_use]
    pub fn with_forced_fallback(
        service: impl Into<String>,
        fallback: EncryptedFileCredentialStore,
    ) -> Self {
        Self {
            service: service.into(),
            fallback,
            use_fallback: AtomicBool::new(true),
        }
    }

    /// Returns `true` when the store is currently operating in encrypted-file fallback mode.
    #[must_use]
    pub fn using_fallback(&self) -> bool {
        self.use_fallback.load(Ordering::Relaxed)
    }

    fn keyring_entry(&self, account: &str) -> Result<keyring::Entry, CredentialError> {
        keyring::Entry::new(&self.service, account)
            .map_err(|err| CredentialError::Unavailable(err.to_string()))
    }
}

impl CredentialStore for KeyringCredentialStore {
    fn get_secret(&self, account: &str) -> Result<Option<String>, CredentialError> {
        if self.using_fallback() {
            return self.fallback.get_secret(account);
        }

        match self.keyring_entry(account) {
            Ok(entry) => match entry.get_password() {
                Ok(secret) => Ok(Some(secret)),
                Err(keyring::Error::NoEntry) => self.fallback.get_secret(account),
                Err(err) if should_fallback(&err) => {
                    self.use_fallback.store(true, Ordering::Relaxed);
                    self.fallback.get_secret(account)
                }
                Err(err) => Err(CredentialError::Unavailable(err.to_string())),
            },
            Err(_) => {
                self.use_fallback.store(true, Ordering::Relaxed);
                self.fallback.get_secret(account)
            }
        }
    }

    fn set_secret(&self, account: &str, secret: &str) -> Result<(), CredentialError> {
        if self.using_fallback() {
            return self.fallback.set_secret(account, secret);
        }

        match self.keyring_entry(account) {
            Ok(entry) => match entry.set_password(secret) {
                Ok(()) => {
                    let _ = self.fallback.delete_secret(account);
                    Ok(())
                }
                Err(err) if should_fallback(&err) => {
                    self.use_fallback.store(true, Ordering::Relaxed);
                    self.fallback.set_secret(account, secret)
                }
                Err(err) => Err(CredentialError::Unavailable(err.to_string())),
            },
            Err(_) => {
                self.use_fallback.store(true, Ordering::Relaxed);
                self.fallback.set_secret(account, secret)
            }
        }
    }

    fn delete_secret(&self, account: &str) -> Result<(), CredentialError> {
        if !self.using_fallback()
            && let Ok(entry) = self.keyring_entry(account)
        {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(err) if should_fallback(&err) => {
                    self.use_fallback.store(true, Ordering::Relaxed);
                }
                Err(err) => return Err(CredentialError::Unavailable(err.to_string())),
            }
        }
        self.fallback.delete_secret(account)
    }
}

fn should_fallback(err: &keyring::Error) -> bool {
    matches!(
        err,
        keyring::Error::NoStorageAccess(_)
            | keyring::Error::PlatformFailure(_)
            | keyring::Error::Ambiguous(_)
    )
}

fn derive_key_path(cred_path: &Path) -> PathBuf {
    let parent = cred_path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = cred_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("credentials.enc");
    parent.join(format!(".{file_name}.key"))
}

fn xor_sha256_ctr(key: &[u8; 32], nonce: &[u8], input: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(input.len());
    let mut counter: u32 = 0;
    for chunk in input.chunks(32) {
        let mut hasher = Sha256::new();
        hasher.update(key);
        hasher.update(nonce);
        hasher.update(counter.to_be_bytes());
        let block = hasher.finalize();
        for (i, byte) in chunk.iter().enumerate() {
            output.push(byte ^ block[i]);
        }
        counter = counter.wrapping_add(1);
    }
    output
}

fn write_owner_only_atomic(path: &Path, bytes: &[u8]) -> Result<(), CredentialError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            CredentialError::Io(format!(
                "failed to create credential directory {}: {err}",
                parent.display()
            ))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    let tmp_name = format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("credentials"),
        Uuid::now_v7()
    );
    let tmp_path = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(tmp_name);

    let write_result = (|| -> Result<(), CredentialError> {
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)
                .map_err(|err| {
                    CredentialError::Io(format!(
                        "failed to create temp credential file {}: {err}",
                        tmp_path.display()
                    ))
                })?
        };
        #[cfg(not(unix))]
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|err| {
                CredentialError::Io(format!(
                    "failed to create temp credential file {}: {err}",
                    tmp_path.display()
                ))
            })?;

        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|err| {
                CredentialError::Io(format!(
                    "failed to write temp credential file {}: {err}",
                    tmp_path.display()
                ))
            })?;
        drop(file);

        enforce_owner_only_perms(&tmp_path)?;
        fs::rename(&tmp_path, path).map_err(|err| {
            CredentialError::Io(format!(
                "failed to finalize credential file {}: {err}",
                path.display()
            ))
        })?;
        enforce_owner_only_perms(path)?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_result
}

fn enforce_owner_only_perms(path: &Path) -> Result<(), CredentialError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|err| {
            CredentialError::Io(format!(
                "failed to set 0600 permissions on {}: {err}",
                path.display()
            ))
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_credential_store_roundtrip_and_delete() {
        let store = MemoryCredentialStore::new();
        assert_eq!(store.get_secret(SYNC_TOKEN_ACCOUNT).unwrap(), None);

        store
            .set_secret(SYNC_TOKEN_ACCOUNT, "pat_secret_12345")
            .unwrap();
        assert_eq!(
            store.get_secret(SYNC_TOKEN_ACCOUNT).unwrap().as_deref(),
            Some("pat_secret_12345")
        );

        store.delete_secret(SYNC_TOKEN_ACCOUNT).unwrap();
        assert_eq!(store.get_secret(SYNC_TOKEN_ACCOUNT).unwrap(), None);
        // Deleting an absent key is idempotent.
        store.delete_secret(SYNC_TOKEN_ACCOUNT).unwrap();
    }

    #[test]
    fn encrypted_file_store_roundtrip_permissions_and_tamper_detection() {
        let temp_dir = std::env::temp_dir().join(format!("opending-cred-test-{}", Uuid::now_v7()));
        let cred_path = temp_dir.join("credentials.enc");
        let store = EncryptedFileCredentialStore::new(&cred_path, "dev.opending.test");

        assert_eq!(store.get_secret(SYNC_TOKEN_ACCOUNT).unwrap(), None);

        let token = "opd_pat_super_secret_token_987654321";
        store.set_secret(SYNC_TOKEN_ACCOUNT, token).unwrap();
        assert_eq!(
            store.get_secret(SYNC_TOKEN_ACCOUNT).unwrap().as_deref(),
            Some(token)
        );

        // Plaintext secret MUST NOT appear on disk.
        let disk_contents = fs::read_to_string(&cred_path).unwrap();
        assert!(disk_contents.starts_with(FILE_FORMAT_PREFIX));
        assert!(!disk_contents.contains(token));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let cred_mode = fs::metadata(&cred_path).unwrap().permissions().mode() & 0o777;
            let key_mode = fs::metadata(store.key_path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(cred_mode, 0o600, "credentials file must be mode 0600");
            assert_eq!(key_mode, 0o600, "key file must be mode 0600");
        }

        // Reopen from disk with a fresh instance.
        let reopened = EncryptedFileCredentialStore::new(&cred_path, "dev.opending.test");
        assert_eq!(
            reopened.get_secret(SYNC_TOKEN_ACCOUNT).unwrap().as_deref(),
            Some(token)
        );

        // Tamper with ciphertext and verify constant-time HMAC rejects it.
        let mut raw_bytes = fs::read(&cred_path).unwrap();
        let mid = FILE_FORMAT_PREFIX.len() + 8;
        raw_bytes[mid] = if raw_bytes[mid] == b'A' { b'B' } else { b'A' };
        fs::write(&cred_path, raw_bytes).unwrap();
        let err = reopened.get_secret(SYNC_TOKEN_ACCOUNT).unwrap_err();
        assert!(matches!(err, CredentialError::Crypto(_)));

        // Overwrite with a fresh secret and delete cleanly.
        let _ = fs::remove_file(&cred_path);
        reopened
            .set_secret(SYNC_TOKEN_ACCOUNT, "fresh_token_2")
            .unwrap();
        assert_eq!(
            reopened.get_secret(SYNC_TOKEN_ACCOUNT).unwrap().as_deref(),
            Some("fresh_token_2")
        );
        reopened.delete_secret(SYNC_TOKEN_ACCOUNT).unwrap();
        assert_eq!(reopened.get_secret(SYNC_TOKEN_ACCOUNT).unwrap(), None);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn keyring_store_forced_fallback_roundtrip() {
        let temp_dir =
            std::env::temp_dir().join(format!("opending-keyring-fallback-{}", Uuid::now_v7()));
        let fallback =
            EncryptedFileCredentialStore::new(temp_dir.join("creds.enc"), "dev.opending.test");
        let store = KeyringCredentialStore::with_forced_fallback("dev.opending.test", fallback);

        assert!(store.using_fallback());
        store
            .set_secret(SYNC_TOKEN_ACCOUNT, "fallback_pat")
            .unwrap();
        assert_eq!(
            store.get_secret(SYNC_TOKEN_ACCOUNT).unwrap().as_deref(),
            Some("fallback_pat")
        );
        store.delete_secret(SYNC_TOKEN_ACCOUNT).unwrap();
        assert_eq!(store.get_secret(SYNC_TOKEN_ACCOUNT).unwrap(), None);

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
