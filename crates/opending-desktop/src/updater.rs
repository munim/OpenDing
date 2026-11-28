//! Opt-in cryptographically signed auto-updater and CLI PATH installer for OpenDing Desktop.
//!
//! Security invariants:
//! - **Air-Gapped Zero Pings:** When `UpdaterPreferences::auto_check_updates` is `false`,
//!   [`UpdaterService::check_for_update_if_auto`] makes zero network calls and immediately
//!   returns [`UpdateCheckOutcome::Disabled`].
//! - **Fail-Closed Ed25519 Signature Verification:** Both the `latest.json` release manifest
//!   and downloaded update artifacts MUST verify against the pinned Ed25519 public key using
//!   strict verification (`verify_strict`). Missing, malformed, tampered, or mismatched
//!   signatures always fail closed with [`UpdaterError::InvalidSignature`].
//! - **HTTPS-Only Artifacts:** Non-HTTPS URLs and URLs containing embedded credentials are
//!   rejected with [`UpdaterError::InsecureUrl`].

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use directories::{BaseDirs, ProjectDirs};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use semver::Version;
use serde::{Deserialize, Serialize};
use tauri::State;
use thiserror::Error;
use url::Url;

use crate::DesktopState;

/// Default filename for persisted desktop updater preferences.
pub const UPDATER_PREFS_FILENAME: &str = "updater-preferences.json";

/// Default HTTPS release manifest endpoint (compatible with Tauri v2 `latest.json`).
pub const DEFAULT_UPDATE_ENDPOINT: &str =
    "https://github.com/munim/OpenDing/releases/latest/download/latest.json";

/// Optional HTTP response header carrying the detached base64 Ed25519 signature of the manifest.
pub const MANIFEST_SIGNATURE_HEADER: &str = "x-opending-signature";

/// Pinned 32-byte Ed25519 release verifying key (base64-encoded).
///
/// Can be overridden at compile time via `OPENDING_UPDATER_PUBKEY` during official release builds.
pub const PINNED_RELEASE_PUBLIC_KEY_BASE64: &str = match option_env!("OPENDING_UPDATER_PUBKEY") {
    Some(key) => key,
    None => "q5urfLNwI2GeSdwUK1jiX9KkxGEYH01rOyKoIpv5C4A=",
};

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

const fn default_auto_check() -> bool {
    true
}

/// Release channel tracked by the desktop auto-updater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    /// Stable tagged releases (`vX.Y.Z`).
    #[default]
    Stable,
    /// Pre-release beta builds.
    Beta,
}

/// Persisted desktop auto-updater preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdaterPreferences {
    /// When `false`, OpenDing makes zero background update pings (air-gapped friendly).
    #[serde(default = "default_auto_check")]
    pub auto_check_updates: bool,
    /// Release channel used when checking for updates.
    #[serde(default)]
    pub channel: UpdateChannel,
}

impl Default for UpdaterPreferences {
    fn default() -> Self {
        Self {
            auto_check_updates: default_auto_check(),
            channel: UpdateChannel::Stable,
        }
    }
}

/// Platform-specific release download entry inside `latest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleasePlatformAsset {
    /// Base64-encoded 64-byte Ed25519 signature over the platform update artifact bytes.
    pub signature: String,
    /// Strict HTTPS URL pointing to the downloadable update artifact.
    pub url: String,
}

/// Release manifest compatible with `tauri-plugin-updater`'s `latest.json` format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    /// SemVer version string (e.g. `"0.2.0"` or `"v0.2.0"`).
    pub version: String,
    /// Human-readable plain-text release notes.
    #[serde(default)]
    pub notes: String,
    /// Optional RFC 3339 publication timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pub_date: Option<String>,
    /// Per-platform signed download descriptors keyed by `<os>-<arch>`.
    pub platforms: BTreeMap<String, ReleasePlatformAsset>,
    /// Optional embedded base64 Ed25519 signature over the canonical manifest payload.
    ///
    /// If omitted, the caller must supply the detached signature via HTTP header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_signature: Option<String>,
}

/// Canonical subset of [`ReleaseManifest`] hashed and verified by Ed25519.
#[derive(Debug, Serialize)]
struct CanonicalManifestPayload<'a> {
    version: &'a str,
    notes: &'a str,
    pub_date: Option<&'a str>,
    platforms: &'a BTreeMap<String, ReleasePlatformAsset>,
}

/// Verified update metadata returned when a newer signed release is available.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateInfo {
    /// Currently running application SemVer version.
    pub current_version: String,
    /// Newly available SemVer version.
    pub version: String,
    /// Plain-text release notes for the available version.
    pub notes: String,
    /// Optional RFC 3339 publication timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pub_date: Option<String>,
    /// Verified HTTPS download URL for the active platform.
    pub download_url: String,
    /// Base64 Ed25519 signature for the platform artifact.
    pub signature: String,
    /// Platform key matched in `latest.json` (e.g. `darwin-aarch64`, `linux-x86_64`).
    pub platform_key: String,
}

/// Result of checking for desktop updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdateCheckOutcome {
    /// Automatic update checks are disabled; zero network requests were made.
    Disabled,
    /// The running version is already equal to or newer than the verified release manifest.
    UpToDate {
        /// Currently running version.
        current_version: String,
        /// Verified version published in the manifest.
        latest_version: String,
    },
    /// A cryptographically verified newer release is available.
    UpdateAvailable(UpdateInfo),
}

/// Raw manifest payload retrieved from an update endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedManifest {
    /// UTF-8 JSON body of `latest.json`.
    pub body: String,
    /// Optional detached base64 Ed25519 signature sent via `X-OpenDing-Signature`.
    pub signature_header: Option<String>,
}

/// Result of installing the bundled `opending` CLI command onto the user's `PATH`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliInstallResult {
    /// Filesystem path where the `opending` symlink or command shim was installed.
    pub installed_path: String,
    /// Bundled `opending` sidecar binary path that the symlink points to.
    pub target_binary: String,
    /// Whether the target directory appears on the current process `PATH`.
    pub on_path: bool,
    /// Human-readable status feedback.
    pub message: String,
}

/// Errors produced by the desktop updater or CLI installer.
#[derive(Debug, Error)]
pub enum UpdaterError {
    /// Filesystem I/O failure.
    #[error("updater I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization or deserialization failure.
    #[error("updater JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// HTTP transport failure while fetching a release manifest.
    #[error("update request failed: {0}")]
    Http(String),
    /// Fail-closed cryptographic verification failure.
    #[error("invalid Ed25519 signature: {0}")]
    InvalidSignature(String),
    /// Malformed or incomplete release manifest.
    #[error("invalid release manifest: {0}")]
    InvalidManifest(String),
    /// Rejected non-HTTPS or credential-bearing URL.
    #[error("insecure update URL rejected: {0}")]
    InsecureUrl(String),
    /// Manifest did not include a build for the active OS/architecture.
    #[error("no release artifact available for platform '{0}'")]
    UnsupportedPlatform(String),
    /// Invalid SemVer string in current version or manifest.
    #[error("invalid semantic version: {0}")]
    InvalidVersion(String),
    /// Bundled CLI binary could not be located next to the desktop executable.
    #[error("bundled opending CLI binary not found: {0}")]
    CliBinaryNotFound(String),
    /// Insufficient permissions to create or update the CLI symlink.
    #[error("permission denied installing CLI at '{path}': {reason}")]
    PermissionDenied {
        /// Target symlink path that could not be written.
        path: PathBuf,
        /// Actionable explanation for the user.
        reason: String,
    },
}

/// Abstract transport used by [`UpdaterService`] to fetch `latest.json`.
#[async_trait]
pub trait ManifestFetcher: Send + Sync + std::fmt::Debug {
    /// Fetches the release manifest JSON from `url`.
    async fn fetch_manifest(&self, url: &str) -> Result<FetchedManifest, UpdaterError>;
}

/// Production HTTPS manifest fetcher backed by `reqwest` (`rustls`).
#[derive(Debug, Clone)]
pub struct ReqwestManifestFetcher {
    client: reqwest::Client,
}

impl Default for ReqwestManifestFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqwestManifestFetcher {
    /// Creates a new HTTPS-only manifest fetcher with conservative timeouts.
    #[must_use]
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(8))
            .user_agent(concat!("OpenDing-Desktop/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { client }
    }
}

#[async_trait]
impl ManifestFetcher for ReqwestManifestFetcher {
    async fn fetch_manifest(&self, url: &str) -> Result<FetchedManifest, UpdaterError> {
        let validated = validate_https_url(url)?;
        let response = self
            .client
            .get(validated)
            .send()
            .await
            .map_err(|err| UpdaterError::Http(err.to_string()))?;

        if !response.status().is_success() {
            return Err(UpdaterError::Http(format!(
                "endpoint returned HTTP {}",
                response.status()
            )));
        }

        let signature_header = response
            .headers()
            .get(MANIFEST_SIGNATURE_HEADER)
            .and_then(|val| val.to_str().ok())
            .map(str::trim)
            .filter(|val| !val.is_empty())
            .map(ToOwned::to_owned);

        let body = response
            .text()
            .await
            .map_err(|err| UpdaterError::Http(err.to_string()))?;

        Ok(FetchedManifest {
            body,
            signature_header,
        })
    }
}

/// Returns the platform-appropriate path for `updater-preferences.json`.
#[must_use]
pub fn default_updater_prefs_path() -> PathBuf {
    if let Some(project_dirs) = ProjectDirs::from("dev", "opending", "OpenDing") {
        return project_dirs.config_dir().join(UPDATER_PREFS_FILENAME);
    }
    std::env::temp_dir()
        .join("opending")
        .join(UPDATER_PREFS_FILENAME)
}

/// Loads persisted [`UpdaterPreferences`] from `path`, returning defaults if absent.
pub fn load_preferences(path: &Path) -> Result<UpdaterPreferences, UpdaterError> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(UpdaterPreferences::default()),
        Err(err) => Err(UpdaterError::Io(err)),
    }
}

/// Atomically persists [`UpdaterPreferences`] to `path` via temp file + `rename` with `0o600` perms.
pub fn save_preferences(path: &Path, prefs: &UpdaterPreferences) -> Result<(), UpdaterError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let payload = serde_json::to_vec_pretty(prefs)?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(UPDATER_PREFS_FILENAME);
    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

    let write_result = (|| -> Result<(), UpdaterError> {
        let mut file = open_private_temp_file(&tmp_path)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        drop(file);
        enforce_private_permissions(&tmp_path)?;
        fs::rename(&tmp_path, path)?;
        enforce_private_permissions(path)?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }

    write_result
}

#[cfg(unix)]
fn open_private_temp_file(path: &Path) -> Result<fs::File, std::io::Error> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_private_temp_file(path: &Path) -> Result<fs::File, std::io::Error> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

#[cfg(unix)]
fn enforce_private_permissions(path: &Path) -> Result<(), std::io::Error> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn enforce_private_permissions(_path: &Path) -> Result<(), std::io::Error> {
    Ok(())
}

/// Validates that `raw` is a strict `https://` URL with a host and no embedded credentials.
pub fn validate_https_url(raw: &str) -> Result<Url, UpdaterError> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed)
        .map_err(|err| UpdaterError::InsecureUrl(format!("malformed URL '{trimmed}': {err}")))?;

    if parsed.scheme() != "https" {
        return Err(UpdaterError::InsecureUrl(format!(
            "scheme '{}' is not permitted; HTTPS is required",
            parsed.scheme()
        )));
    }

    if parsed.host_str().is_none_or(|h| h.trim().is_empty()) {
        return Err(UpdaterError::InsecureUrl(
            "HTTPS URL must specify a non-empty host".to_owned(),
        ));
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(UpdaterError::InsecureUrl(
            "embedded credentials are not permitted in update URLs".to_owned(),
        ));
    }

    Ok(parsed)
}

/// Parses a base64-encoded 32-byte Ed25519 verifying key.
pub fn parse_verifying_key(pubkey_b64: &str) -> Result<VerifyingKey, UpdaterError> {
    let trimmed = pubkey_b64.trim();
    if trimmed.is_empty() {
        return Err(UpdaterError::InvalidSignature(
            "Ed25519 public key is empty".to_owned(),
        ));
    }
    let decoded = BASE64_STANDARD.decode(trimmed).map_err(|err| {
        UpdaterError::InvalidSignature(format!("invalid public key base64: {err}"))
    })?;
    let bytes: [u8; 32] = decoded.try_into().map_err(|v: Vec<u8>| {
        UpdaterError::InvalidSignature(format!(
            "Ed25519 public key must be 32 bytes, got {}",
            v.len()
        ))
    })?;
    VerifyingKey::from_bytes(&bytes)
        .map_err(|err| UpdaterError::InvalidSignature(format!("invalid Ed25519 public key: {err}")))
}

/// Parses a base64-encoded 64-byte Ed25519 signature.
pub fn parse_signature(signature_b64: &str) -> Result<Signature, UpdaterError> {
    let trimmed = signature_b64.trim();
    if trimmed.is_empty() {
        return Err(UpdaterError::InvalidSignature(
            "signature is missing or empty".to_owned(),
        ));
    }
    let decoded = BASE64_STANDARD.decode(trimmed).map_err(|err| {
        UpdaterError::InvalidSignature(format!("invalid signature base64: {err}"))
    })?;
    let bytes: [u8; 64] = decoded.try_into().map_err(|v: Vec<u8>| {
        UpdaterError::InvalidSignature(format!(
            "Ed25519 signature must be 64 bytes, got {}",
            v.len()
        ))
    })?;
    Ok(Signature::from_bytes(&bytes))
}

/// Produces deterministic canonical JSON bytes for signing and verifying [`ReleaseManifest`].
pub fn canonical_manifest_payload(manifest: &ReleaseManifest) -> Result<Vec<u8>, UpdaterError> {
    let canonical = CanonicalManifestPayload {
        version: &manifest.version,
        notes: &manifest.notes,
        pub_date: manifest.pub_date.as_deref(),
        platforms: &manifest.platforms,
    };
    Ok(serde_json::to_vec(&canonical)?)
}

/// Signs arbitrary bytes with an Ed25519 [`SigningKey`], returning a base64 signature string.
#[must_use]
pub fn sign_ed25519_bytes(payload: &[u8], signing_key: &SigningKey) -> String {
    let sig = signing_key.sign(payload);
    BASE64_STANDARD.encode(sig.to_bytes())
}

/// Verifies `payload` against a base64 Ed25519 signature and public key using strict verification.
///
/// Fails closed with [`UpdaterError::InvalidSignature`] on any mismatch or malformed input.
pub fn verify_ed25519_bytes(
    payload: &[u8],
    signature_b64: &str,
    pubkey_b64: &str,
) -> Result<(), UpdaterError> {
    let verifying_key = parse_verifying_key(pubkey_b64)?;
    let signature = parse_signature(signature_b64)?;
    verifying_key
        .verify_strict(payload, &signature)
        .map_err(|err| UpdaterError::InvalidSignature(format!("signature mismatch: {err}")))
}

/// Verifies a [`ReleaseManifest`]'s Ed25519 signature and validates the active platform entry.
///
/// Requires a valid manifest signature either in `detached_sig_header` or
/// `manifest.manifest_signature`. Also enforces strict HTTPS-only artifact URLs and a valid
/// 64-byte base64 Ed25519 signature field on the platform entry.
pub fn verify_manifest_and_extract_platform(
    manifest: &ReleaseManifest,
    detached_sig_header: Option<&str>,
    platform_key: &str,
    pubkey_b64: &str,
) -> Result<ReleasePlatformAsset, UpdaterError> {
    let manifest_sig = detached_sig_header
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            manifest
                .manifest_signature
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| {
            UpdaterError::InvalidSignature("release manifest signature is missing".to_owned())
        })?;

    let canonical = canonical_manifest_payload(manifest)?;
    verify_ed25519_bytes(&canonical, manifest_sig, pubkey_b64)?;

    let asset = manifest
        .platforms
        .get(platform_key)
        .ok_or_else(|| UpdaterError::UnsupportedPlatform(platform_key.to_owned()))?;

    // Validate the artifact signature is present and structurally valid Ed25519 (fail closed).
    let _ = parse_signature(&asset.signature)?;

    // Reject any non-HTTPS or credential-bearing artifact download URL.
    let _ = validate_https_url(&asset.url)?;

    Ok(asset.clone())
}

/// Verifies downloaded artifact bytes against the Ed25519 signature in [`ReleasePlatformAsset`].
pub fn verify_artifact_signature(
    artifact_bytes: &[u8],
    asset: &ReleasePlatformAsset,
    pubkey_b64: &str,
) -> Result<(), UpdaterError> {
    verify_ed25519_bytes(artifact_bytes, &asset.signature, pubkey_b64)
}

/// Parses a SemVer string, tolerating an optional leading `'v'` prefix (e.g. `v0.2.0`).
pub fn parse_semver(raw: &str) -> Result<Version, UpdaterError> {
    let normalized = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    Version::parse(normalized)
        .map_err(|err| UpdaterError::InvalidVersion(format!("'{raw}': {err}")))
}

/// Returns `true` when `candidate` is strictly newer than `current` under SemVer rules.
pub fn is_newer_version(current: &str, candidate: &str) -> Result<bool, UpdaterError> {
    let current_ver = parse_semver(current)?;
    let candidate_ver = parse_semver(candidate)?;
    Ok(candidate_ver > current_ver)
}

/// Returns the Tauri updater platform key for the current OS and CPU architecture.
#[must_use]
pub const fn current_platform_key() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "darwin-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "darwin-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-aarch64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-aarch64"
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    {
        "unknown"
    }
}

/// Stateful desktop updater service managing preferences, manifest verification, and checks.
#[derive(Debug)]
pub struct UpdaterService {
    prefs_path: PathBuf,
    prefs: Mutex<UpdaterPreferences>,
    endpoint_url: String,
    public_key_b64: String,
    current_version: String,
    platform_key: String,
    fetcher: Arc<dyn ManifestFetcher>,
}

impl UpdaterService {
    /// Creates a new [`UpdaterService`] using default paths, pinned Ed25519 key, and HTTPS fetcher.
    #[must_use]
    pub fn new_default() -> Self {
        let prefs_path = default_updater_prefs_path();
        Self::new(
            prefs_path,
            DEFAULT_UPDATE_ENDPOINT.to_owned(),
            PINNED_RELEASE_PUBLIC_KEY_BASE64.to_owned(),
            env!("CARGO_PKG_VERSION").to_owned(),
            current_platform_key().to_owned(),
            Arc::new(ReqwestManifestFetcher::new()),
        )
    }

    /// Creates a configurable [`UpdaterService`] with injected storage path, key, and fetcher.
    #[must_use]
    pub fn new(
        prefs_path: PathBuf,
        endpoint_url: String,
        public_key_b64: String,
        current_version: String,
        platform_key: String,
        fetcher: Arc<dyn ManifestFetcher>,
    ) -> Self {
        let initial = load_preferences(&prefs_path).unwrap_or_default();
        Self {
            prefs_path,
            prefs: Mutex::new(initial),
            endpoint_url,
            public_key_b64,
            current_version,
            platform_key,
            fetcher,
        }
    }

    /// Returns the current [`UpdaterPreferences`].
    #[must_use]
    pub fn preferences(&self) -> UpdaterPreferences {
        self.prefs
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Updates `auto_check_updates` and persists atomically with `0o600` permissions.
    pub fn set_auto_check(&self, enabled: bool) -> Result<UpdaterPreferences, UpdaterError> {
        let mut updated = self.preferences();
        updated.auto_check_updates = enabled;
        save_preferences(&self.prefs_path, &updated)?;
        if let Ok(mut guard) = self.prefs.lock() {
            *guard = updated.clone();
        }
        Ok(updated)
    }

    /// Checks for updates ONLY when `auto_check_updates` is enabled.
    ///
    /// **Air-Gapped Invariant:** When `auto_check_updates == false`, this method performs
    /// zero network requests and immediately returns [`UpdateCheckOutcome::Disabled`].
    pub async fn check_for_update_if_auto(&self) -> Result<UpdateCheckOutcome, UpdaterError> {
        if !self.preferences().auto_check_updates {
            return Ok(UpdateCheckOutcome::Disabled);
        }
        self.check_now().await
    }

    /// Explicitly checks the configured release endpoint and verifies the Ed25519 signature.
    pub async fn check_now(&self) -> Result<UpdateCheckOutcome, UpdaterError> {
        let _ = validate_https_url(&self.endpoint_url)?;
        let fetched = self.fetcher.fetch_manifest(&self.endpoint_url).await?;
        let manifest: ReleaseManifest = serde_json::from_str(&fetched.body).map_err(|err| {
            UpdaterError::InvalidManifest(format!("failed to parse latest.json: {err}"))
        })?;

        let asset = verify_manifest_and_extract_platform(
            &manifest,
            fetched.signature_header.as_deref(),
            &self.platform_key,
            &self.public_key_b64,
        )?;

        let newer = is_newer_version(&self.current_version, &manifest.version)?;
        let latest_version = parse_semver(&manifest.version)?.to_string();
        let current_version = parse_semver(&self.current_version)?.to_string();

        if newer {
            Ok(UpdateCheckOutcome::UpdateAvailable(UpdateInfo {
                current_version,
                version: latest_version,
                notes: manifest.notes,
                pub_date: manifest.pub_date,
                download_url: asset.url,
                signature: asset.signature,
                platform_key: self.platform_key.clone(),
            }))
        } else {
            Ok(UpdateCheckOutcome::UpToDate {
                current_version,
                latest_version,
            })
        }
    }
}

/// Resolves the bundled `opending` CLI sidecar binary relative to `current_exe`.
pub fn resolve_bundled_cli_binary_from(current_exe: &Path) -> Result<PathBuf, UpdaterError> {
    let binary_name = if cfg!(windows) {
        "opending.exe"
    } else {
        "opending"
    };

    let mut candidates = Vec::new();
    if let Some(exe_dir) = current_exe.parent() {
        candidates.push(exe_dir.join(binary_name));
        if let Some(parent_dir) = exe_dir.parent() {
            // macOS .app bundle (`Contents/MacOS/opending-desktop` -> `Contents/Resources/opending`)
            candidates.push(parent_dir.join("Resources").join(binary_name));
            // Linux / Flatpak layout (`bin/opending-desktop` -> `bin/opending`)
            candidates.push(parent_dir.join("bin").join(binary_name));
        }
    }

    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }

    let searched: Vec<String> = candidates.iter().map(|p| p.display().to_string()).collect();
    Err(UpdaterError::CliBinaryNotFound(format!(
        "searched {}",
        searched.join(", ")
    )))
}

/// Returns candidate CLI install targets for the current platform (user-writable first, then system).
#[must_use]
pub fn default_cli_install_targets() -> Vec<PathBuf> {
    let mut targets = Vec::new();
    if let Some(base_dirs) = BaseDirs::new() {
        let home = base_dirs.home_dir();
        if cfg!(windows) {
            targets.push(
                base_dirs
                    .data_local_dir()
                    .join("OpenDing")
                    .join("bin")
                    .join("opending.exe"),
            );
        } else {
            targets.push(home.join(".local").join("bin").join("opending"));
            targets.push(PathBuf::from("/usr/local/bin/opending"));
        }
    } else if !cfg!(windows) {
        targets.push(PathBuf::from("/usr/local/bin/opending"));
    }
    targets
}

fn dir_is_on_path(dir: &Path) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|entry| entry == dir)
}

/// Creates or atomically updates a symlink at `target_link` pointing to `source_binary`.
pub fn install_cli_symlink(
    source_binary: &Path,
    target_link: &Path,
) -> Result<CliInstallResult, UpdaterError> {
    if !source_binary.is_file() {
        return Err(UpdaterError::CliBinaryNotFound(
            source_binary.display().to_string(),
        ));
    }

    let parent = target_link.parent().ok_or_else(|| {
        UpdaterError::InvalidManifest(format!(
            "CLI install path '{}' has no parent directory",
            target_link.display()
        ))
    })?;

    if !parent.as_os_str().is_empty()
        && let Err(err) = fs::create_dir_all(parent)
    {
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            return Err(UpdaterError::PermissionDenied {
                path: target_link.to_path_buf(),
                reason: format!(
                    "cannot create directory '{}'; try installing to ~/.local/bin/opending or run with elevated privileges",
                    parent.display()
                ),
            });
        }
        return Err(UpdaterError::Io(err));
    }

    let canonical_source = fs::canonicalize(source_binary).unwrap_or_else(|_| source_binary.into());
    install_link_impl(&canonical_source, target_link)?;

    let on_path = dir_is_on_path(parent);
    let message = if on_path {
        format!(
            "Installed 'opending' CLI at {} (already on PATH).",
            target_link.display()
        )
    } else {
        format!(
            "Installed 'opending' CLI at {}. Add {} to your PATH to invoke 'opending' from any terminal.",
            target_link.display(),
            parent.display()
        )
    };

    Ok(CliInstallResult {
        installed_path: target_link.display().to_string(),
        target_binary: canonical_source.display().to_string(),
        on_path,
        message,
    })
}

#[cfg(unix)]
fn install_link_impl(source_binary: &Path, target_link: &Path) -> Result<(), UpdaterError> {
    use std::os::unix::fs::symlink;

    let file_name = target_link
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("opending");
    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_link =
        target_link.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

    if let Err(err) = symlink(source_binary, &tmp_link) {
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            return Err(UpdaterError::PermissionDenied {
                path: target_link.to_path_buf(),
                reason: format!(
                    "directory '{}' is not writable; run `sudo ln -sf {} {}` or install to ~/.local/bin/opending",
                    target_link
                        .parent()
                        .map_or_else(|| "/usr/local/bin".to_owned(), |p| p.display().to_string()),
                    source_binary.display(),
                    target_link.display()
                ),
            });
        }
        return Err(UpdaterError::Io(err));
    }

    if let Err(err) = fs::rename(&tmp_link, target_link) {
        let _ = fs::remove_file(&tmp_link);
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            return Err(UpdaterError::PermissionDenied {
                path: target_link.to_path_buf(),
                reason: format!(
                    "cannot replace '{}'; check permissions or install to ~/.local/bin/opending",
                    target_link.display()
                ),
            });
        }
        return Err(UpdaterError::Io(err));
    }

    Ok(())
}

#[cfg(not(unix))]
fn install_link_impl(source_binary: &Path, target_link: &Path) -> Result<(), UpdaterError> {
    fs::copy(source_binary, target_link).map_err(|err| {
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            UpdaterError::PermissionDenied {
                path: target_link.to_path_buf(),
                reason: "target directory is not writable".to_owned(),
            }
        } else {
            UpdaterError::Io(err)
        }
    })?;
    Ok(())
}

/// Attempts CLI installation across `preferred_targets` in order, returning clear feedback.
pub fn install_cli_command_with_paths(
    source_binary: &Path,
    preferred_targets: &[PathBuf],
) -> Result<CliInstallResult, UpdaterError> {
    if preferred_targets.is_empty() {
        return Err(UpdaterError::InvalidManifest(
            "no CLI installation target paths configured".to_owned(),
        ));
    }

    let mut last_err: Option<UpdaterError> = None;
    for target in preferred_targets {
        match install_cli_symlink(source_binary, target) {
            Ok(result) => return Ok(result),
            Err(err @ UpdaterError::PermissionDenied { .. }) => {
                last_err = Some(err);
            }
            Err(err) => return Err(err),
        }
    }

    Err(last_err.unwrap_or_else(|| {
        UpdaterError::InvalidManifest("failed to install opending CLI".to_owned())
    }))
}

/// One-click helper locating the bundled `opending` sidecar and installing it to `PATH`.
pub fn install_cli_command() -> Result<CliInstallResult, UpdaterError> {
    let current_exe = std::env::current_exe()?;
    let source_binary = resolve_bundled_cli_binary_from(&current_exe)?;
    let targets = default_cli_install_targets();
    install_cli_command_with_paths(&source_binary, &targets)
}

/// Tauri IPC command returning persisted updater preferences.
#[tauri::command]
pub fn updater_get_preferences(state: State<'_, DesktopState>) -> UpdaterPreferences {
    state.updater().preferences()
}

/// Tauri IPC command toggling automatic update checks (persisted with `0o600` perms).
#[tauri::command]
pub fn updater_set_auto_check(
    state: State<'_, DesktopState>,
    enabled: bool,
) -> Result<UpdaterPreferences, String> {
    state
        .updater()
        .set_auto_check(enabled)
        .map_err(|err| err.to_string())
}

/// Tauri IPC command performing an explicit signed update check right now.
#[tauri::command]
pub async fn updater_check_now(
    state: State<'_, DesktopState>,
) -> Result<UpdateCheckOutcome, String> {
    state
        .updater()
        .check_now()
        .await
        .map_err(|err| err.to_string())
}

/// Tauri IPC command installing/updating the `opending` CLI command symlink.
#[tauri::command]
pub fn updater_install_cli_command(
    _state: State<'_, DesktopState>,
) -> Result<CliInstallResult, String> {
    install_cli_command().map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn temp_dir(name: &str) -> PathBuf {
        let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "opending-updater-test-{name}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create test temp dir");
        dir
    }

    fn test_keypair(seed_byte: u8) -> (SigningKey, String) {
        let signing_key = SigningKey::from_bytes(&[seed_byte; 32]);
        let pubkey_b64 = BASE64_STANDARD.encode(signing_key.verifying_key().to_bytes());
        (signing_key, pubkey_b64)
    }

    fn build_signed_manifest(
        version: &str,
        url: &str,
        artifact_bytes: &[u8],
        signing_key: &SigningKey,
        embed_sig: bool,
    ) -> (ReleaseManifest, String) {
        let artifact_sig = sign_ed25519_bytes(artifact_bytes, signing_key);
        let mut platforms = BTreeMap::new();
        platforms.insert(
            "linux-x86_64".to_owned(),
            ReleasePlatformAsset {
                signature: artifact_sig,
                url: url.to_owned(),
            },
        );
        let mut manifest = ReleaseManifest {
            version: version.to_owned(),
            notes: "Calm Paper visual polish & faster sync.".to_owned(),
            pub_date: Some("2026-11-28T12:00:00Z".to_owned()),
            platforms,
            manifest_signature: None,
        };
        let canonical = canonical_manifest_payload(&manifest).expect("canonicalize manifest");
        let manifest_sig = sign_ed25519_bytes(&canonical, signing_key);
        if embed_sig {
            manifest.manifest_signature = Some(manifest_sig.clone());
        }
        (manifest, manifest_sig)
    }

    #[derive(Debug)]
    struct CountingMockFetcher {
        calls: Arc<AtomicUsize>,
        response: FetchedManifest,
    }

    #[async_trait]
    impl ManifestFetcher for CountingMockFetcher {
        async fn fetch_manifest(&self, _url: &str) -> Result<FetchedManifest, UpdaterError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.response.clone())
        }
    }

    #[test]
    fn pinned_release_public_key_is_valid_ed25519() {
        let key = parse_verifying_key(PINNED_RELEASE_PUBLIC_KEY_BASE64);
        assert!(key.is_ok(), "pinned public key must parse cleanly: {key:?}");
    }

    #[tokio::test]
    async fn air_gapped_auto_check_disabled_makes_zero_network_calls() {
        let dir = temp_dir("airgap");
        let prefs_path = dir.join(UPDATER_PREFS_FILENAME);
        let (signing_key, pubkey_b64) = test_keypair(0x11);
        let (manifest, sig) = build_signed_manifest(
            "0.2.0",
            "https://github.com/munim/OpenDing/releases/download/v0.2.0/OpenDing.AppImage",
            b"artifact-bytes",
            &signing_key,
            true,
        );

        let calls = Arc::new(AtomicUsize::new(0));
        let fetcher = Arc::new(CountingMockFetcher {
            calls: Arc::clone(&calls),
            response: FetchedManifest {
                body: serde_json::to_string(&manifest).expect("serialize manifest"),
                signature_header: Some(sig),
            },
        });

        let service = UpdaterService::new(
            prefs_path.clone(),
            DEFAULT_UPDATE_ENDPOINT.to_owned(),
            pubkey_b64,
            "0.1.0".to_owned(),
            "linux-x86_64".to_owned(),
            fetcher,
        );

        let updated_prefs = service.set_auto_check(false).expect("disable auto check");
        assert!(!updated_prefs.auto_check_updates);

        let outcome = service
            .check_for_update_if_auto()
            .await
            .expect("air-gapped check must return Disabled");
        assert_eq!(outcome, UpdateCheckOutcome::Disabled);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "air-gapped mode MUST make zero network requests"
        );

        // Explicit manual check still works when the user clicks "Check Now".
        let manual = service.check_now().await.expect("manual check succeeds");
        assert!(matches!(manual, UpdateCheckOutcome::UpdateAvailable(_)));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ed25519_valid_manifest_and_artifact_verify_cleanly() {
        let (signing_key, pubkey_b64) = test_keypair(0x22);
        let artifact = b"opending-desktop-binary-payload-v0.2.0";
        let (manifest, sig_header) = build_signed_manifest(
            "0.2.0",
            "https://github.com/munim/OpenDing/releases/download/v0.2.0/OpenDing.AppImage",
            artifact,
            &signing_key,
            false,
        );

        let asset = verify_manifest_and_extract_platform(
            &manifest,
            Some(&sig_header),
            "linux-x86_64",
            &pubkey_b64,
        )
        .expect("signed manifest must verify");

        verify_artifact_signature(artifact, &asset, &pubkey_b64)
            .expect("signed artifact must verify");
    }

    #[test]
    fn ed25519_fails_closed_on_tampered_missing_wrong_key_or_non_https() {
        let (signing_key, pubkey_b64) = test_keypair(0x33);
        let (_, wrong_pubkey_b64) = test_keypair(0x44);
        let artifact = b"authentic-opending-release-bytes";
        let (manifest, sig) = build_signed_manifest(
            "0.2.0",
            "https://github.com/munim/OpenDing/releases/download/v0.2.0/OpenDing.AppImage",
            artifact,
            &signing_key,
            false,
        );

        // 1. Missing signature -> fail closed
        let err =
            verify_manifest_and_extract_platform(&manifest, None, "linux-x86_64", &pubkey_b64)
                .expect_err("missing signature must fail closed");
        assert!(matches!(err, UpdaterError::InvalidSignature(_)));

        // 2. Corrupted/tampered signature -> fail closed
        let mut bad_sig_bytes = BASE64_STANDARD.decode(&sig).expect("decode sig");
        bad_sig_bytes[0] ^= 0xFF;
        let bad_sig = BASE64_STANDARD.encode(bad_sig_bytes);
        let err = verify_manifest_and_extract_platform(
            &manifest,
            Some(&bad_sig),
            "linux-x86_64",
            &pubkey_b64,
        )
        .expect_err("tampered signature must fail closed");
        assert!(matches!(err, UpdaterError::InvalidSignature(_)));

        // 3. Tampered manifest payload -> fail closed
        let mut tampered_manifest = manifest.clone();
        tampered_manifest.notes = "injected malicious notes".to_owned();
        let err = verify_manifest_and_extract_platform(
            &tampered_manifest,
            Some(&sig),
            "linux-x86_64",
            &pubkey_b64,
        )
        .expect_err("tampered payload must fail closed");
        assert!(matches!(err, UpdaterError::InvalidSignature(_)));

        // 4. Wrong public key -> fail closed
        let err = verify_manifest_and_extract_platform(
            &manifest,
            Some(&sig),
            "linux-x86_64",
            &wrong_pubkey_b64,
        )
        .expect_err("wrong public key must fail closed");
        assert!(matches!(err, UpdaterError::InvalidSignature(_)));

        // 5. Tampered artifact bytes -> fail closed
        let asset = verify_manifest_and_extract_platform(
            &manifest,
            Some(&sig),
            "linux-x86_64",
            &pubkey_b64,
        )
        .expect("manifest valid");
        let err = verify_artifact_signature(b"tampered-artifact-bytes", &asset, &pubkey_b64)
            .expect_err("tampered artifact must fail closed");
        assert!(matches!(err, UpdaterError::InvalidSignature(_)));

        // 6. Non-HTTPS URL -> rejected even if validly signed
        let (http_manifest, http_sig) = build_signed_manifest(
            "0.2.0",
            "http://releases.example.com/OpenDing.AppImage",
            artifact,
            &signing_key,
            false,
        );
        let err = verify_manifest_and_extract_platform(
            &http_manifest,
            Some(&http_sig),
            "linux-x86_64",
            &pubkey_b64,
        )
        .expect_err("HTTP URL must be rejected");
        assert!(matches!(err, UpdaterError::InsecureUrl(_)));

        // 7. Credential-bearing HTTPS URL -> rejected
        let err = validate_https_url("https://user:pass@github.com/munim/OpenDing/latest.json")
            .expect_err("URL with credentials must be rejected");
        assert!(matches!(err, UpdaterError::InsecureUrl(_)));
    }

    #[test]
    fn semver_comparison_handles_newer_same_older_and_v_prefix() {
        assert!(is_newer_version("0.1.0", "0.2.0").expect("newer"));
        assert!(is_newer_version("0.1.0", "v0.1.1").expect("v-prefix newer"));
        assert!(!is_newer_version("0.1.0", "0.1.0").expect("same"));
        assert!(!is_newer_version("0.2.0", "0.1.9").expect("older"));
        assert!(is_newer_version("0.1.0-beta.1", "0.1.0").expect("stable beats beta"));
        assert!(matches!(
            is_newer_version("0.1.0", "not-a-version"),
            Err(UpdaterError::InvalidVersion(_))
        ));
    }

    #[test]
    fn preferences_persist_atomically_with_0600_permissions() {
        let dir = temp_dir("prefs");
        let path = dir.join(UPDATER_PREFS_FILENAME);

        // Missing file loads defaults (`auto_check_updates = true`).
        let initial = load_preferences(&path).expect("load default prefs");
        assert!(initial.auto_check_updates);
        assert_eq!(initial.channel, UpdateChannel::Stable);

        let custom = UpdaterPreferences {
            auto_check_updates: false,
            channel: UpdateChannel::Beta,
        };
        save_preferences(&path, &custom).expect("save prefs");
        let loaded = load_preferences(&path).expect("reload prefs");
        assert_eq!(loaded, custom);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path)
                .expect("read metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "updater prefs must have 0600 permissions");
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_symlink_installer_creates_and_updates_symlink_in_temp_dir() {
        let dir = temp_dir("cli-install");
        let bin_v1 = dir.join("bundle-v1").join("opending");
        let bin_v2 = dir.join("bundle-v2").join("opending");
        fs::create_dir_all(bin_v1.parent().unwrap()).expect("mkdir v1");
        fs::create_dir_all(bin_v2.parent().unwrap()).expect("mkdir v2");
        fs::write(&bin_v1, b"#!/bin/sh\necho v1\n").expect("write v1");
        fs::write(&bin_v2, b"#!/bin/sh\necho v2\n").expect("write v2");

        let link_path = dir.join("local-bin").join("opending");

        let res1 = install_cli_symlink(&bin_v1, &link_path).expect("install v1 symlink");
        assert_eq!(PathBuf::from(&res1.installed_path), link_path);
        assert!(link_path.exists());
        #[cfg(unix)]
        {
            let target1 = fs::read_link(&link_path).expect("read v1 link");
            assert_eq!(target1, fs::canonicalize(&bin_v1).unwrap());
        }

        // Re-installing over an existing symlink updates it cleanly.
        let res2 = install_cli_symlink(&bin_v2, &link_path).expect("update to v2 symlink");
        assert_eq!(PathBuf::from(&res2.installed_path), link_path);
        #[cfg(unix)]
        {
            let target2 = fs::read_link(&link_path).expect("read v2 link");
            assert_eq!(target2, fs::canonicalize(&bin_v2).unwrap());
        }

        // Missing source binary returns CliBinaryNotFound.
        let missing_err = install_cli_symlink(&dir.join("does-not-exist"), &link_path)
            .expect_err("missing binary must error");
        assert!(matches!(missing_err, UpdaterError::CliBinaryNotFound(_)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_desktop_icons_have_valid_png_ico_and_icns_headers() {
        let icons_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("icons");
        let png_magic = b"\x89PNG\r\n\x1a\n";

        // 1. Validate all required PNGs + exact IHDR dimensions.
        let expected_pngs = [
            ("32x32.png", 32u32, 32u32),
            ("128x128.png", 128u32, 128u32),
            ("128x128@2x.png", 256u32, 256u32),
            ("icon.png", 512u32, 512u32),
            ("tray-template.png", 22u32, 22u32),
            ("tray-template@2x.png", 44u32, 44u32),
        ];
        for (file, exp_w, exp_h) in expected_pngs {
            let bytes = fs::read(icons_dir.join(file))
                .unwrap_or_else(|err| panic!("failed to read icons/{file}: {err}"));
            assert!(bytes.len() >= 24, "icons/{file} truncated");
            assert_eq!(&bytes[..8], png_magic, "icons/{file} invalid PNG magic");
            assert_eq!(&bytes[12..16], b"IHDR", "icons/{file} missing IHDR chunk");
            let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
            let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
            assert_eq!((w, h), (exp_w, exp_h), "icons/{file} unexpected dimensions");
        }

        // 2. Validate Windows multi-size icon.ico (16/32/48/256 PNG-in-ICO).
        let ico = fs::read(icons_dir.join("icon.ico")).expect("read icons/icon.ico");
        assert!(ico.len() >= 6 + 4 * 16, "icon.ico too small");
        assert_eq!(&ico[0..4], &[0, 0, 1, 0], "invalid ICO header");
        let count = u16::from_le_bytes([ico[4], ico[5]]);
        assert_eq!(count, 4, "icon.ico must embed 4 sizes (16/32/48/256)");
        let mut sizes = Vec::new();
        for idx in 0..usize::from(count) {
            let base = 6 + idx * 16;
            let w = if ico[base] == 0 {
                256u32
            } else {
                u32::from(ico[base])
            };
            let h = if ico[base + 1] == 0 {
                256u32
            } else {
                u32::from(ico[base + 1])
            };
            let byte_len =
                u32::from_le_bytes(ico[base + 8..base + 12].try_into().unwrap()) as usize;
            let offset = u32::from_le_bytes(ico[base + 12..base + 16].try_into().unwrap()) as usize;
            assert_eq!(w, h, "ICO entry must be square");
            assert!(
                offset + byte_len <= ico.len(),
                "ICO entry payload out of bounds"
            );
            assert_eq!(
                &ico[offset..offset + 8],
                png_magic,
                "ICO entry {w}x{h} must contain PNG payload"
            );
            sizes.push(w);
        }
        assert_eq!(sizes, vec![16, 32, 48, 256]);

        // 3. Validate macOS icon.icns (`icns` magic + ic07/ic08/ic09 PNG chunks).
        let icns = fs::read(icons_dir.join("icon.icns")).expect("read icons/icon.icns");
        assert!(icns.len() >= 8, "icon.icns too small");
        assert_eq!(&icns[0..4], b"icns", "invalid ICNS magic");
        let declared_len = u32::from_be_bytes(icns[4..8].try_into().unwrap()) as usize;
        assert_eq!(declared_len, icns.len(), "ICNS length header mismatch");

        let mut found_types = Vec::new();
        let mut cursor = 8usize;
        while cursor + 8 <= icns.len() {
            let ostype = &icns[cursor..cursor + 4];
            let chunk_len =
                u32::from_be_bytes(icns[cursor + 4..cursor + 8].try_into().unwrap()) as usize;
            assert!(
                chunk_len >= 16 && cursor + chunk_len <= icns.len(),
                "invalid ICNS chunk length"
            );
            let payload = &icns[cursor + 8..cursor + chunk_len];
            assert_eq!(
                &payload[..8],
                png_magic,
                "ICNS chunk {:?} must contain PNG payload",
                std::str::from_utf8(ostype)
            );
            found_types.push(ostype.to_vec());
            cursor += chunk_len;
        }
        assert_eq!(cursor, icns.len(), "ICNS trailing bytes");
        assert!(found_types.contains(&b"ic07".to_vec()), "missing ic07");
        assert!(found_types.contains(&b"ic08".to_vec()), "missing ic08");
        assert!(found_types.contains(&b"ic09".to_vec()), "missing ic09");
    }
}
