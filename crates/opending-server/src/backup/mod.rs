//! Automated online SQLite backup, optional AES-256-GCM encryption, local & S3 storage sinks,
//! retention pruning, cron scheduler, Prometheus-ready metrics, and CLI (`backup now|verify|restore`).

pub mod cli;
pub mod config;
pub mod crypto;
pub mod local;
pub mod retention;
pub mod s3;
pub mod scheduler;
pub mod sqlite_hot;

#[cfg(test)]
mod tests;

use std::fmt;
use std::path::PathBuf;

use async_trait::async_trait;
use jiff::Timestamp;
use thiserror::Error;

pub use crate::backup::config::{
    BACKUP_CRON_ENV, BACKUP_ENCRYPTION_KEY_ENV, BACKUP_LOCAL_DIR_ENV, BACKUP_RETENTION_DAYS_ENV,
    BACKUP_S3_ACCESS_KEY_ENV, BACKUP_S3_BUCKET_ENV, BACKUP_S3_ENDPOINT_ENV, BACKUP_S3_PREFIX_ENV,
    BACKUP_S3_REGION_ENV, BACKUP_S3_SECRET_KEY_ENV, BackupConfig, BackupConfigError,
    BackupEncryptionKey, CronError, CronSchedule, DEFAULT_BACKUP_CRON, DEFAULT_RETENTION_DAYS,
    DEFAULT_S3_REGION, MIN_KEEP_BACKUPS, S3BackupConfig,
};
pub use crate::backup::crypto::{
    BackupCipher, BackupCryptoError, ENCRYPTED_MAGIC, MAX_DECOMPRESSED_BACKUP_BYTES, decode_backup,
    encode_backup, gzip_decompress_with_limit, is_encrypted, is_gzip, sha256_hex,
};
pub use crate::backup::local::LocalBackupSink;
pub use crate::backup::retention::{RetentionPolicy, RetentionReport, select_expired_backups};
pub use crate::backup::s3::S3BackupSink;
pub use crate::backup::scheduler::{
    BackupMetrics, BackupMetricsSnapshot, BackupRunReport, BackupService, METRIC_FAILURES_TOTAL,
    METRIC_LAST_BACKUP_SIZE_BYTES, METRIC_LAST_SUCCESS_TIMESTAMP, METRIC_SUCCESSES_TOTAL,
};
pub use crate::backup::sqlite_hot::{
    VerifiedBackupInfo, create_hot_snapshot, create_hot_snapshot_from_pool, restore_backup_file,
    verify_backup_bytes, verify_backup_file,
};

/// Canonical prefix for generated OpenDing SQLite backup artifacts.
pub const BACKUP_FILENAME_PREFIX: &str = "opending-backup-";
/// File extension for compressed unencrypted SQLite backups.
pub const BACKUP_EXT_GZ: &str = ".sqlite.gz";
/// File extension for compressed & AES-256-GCM encrypted SQLite backups.
pub const BACKUP_EXT_ENC: &str = ".sqlite.gz.enc";

/// Unified error type for backup, verification, storage sink, and restore operations.
#[derive(Debug, Error)]
pub enum BackupError {
    /// Invalid backup configuration or cron expression.
    #[error("backup configuration error: {0}")]
    Config(#[from] BackupConfigError),
    /// Compression or AES-256-GCM encryption/decryption failure.
    #[error("backup crypto error: {0}")]
    Crypto(#[from] BackupCryptoError),
    /// SQLite database or `VACUUM INTO` error.
    #[error("SQLite backup error: {0}")]
    Sqlite(#[from] sqlx::Error),
    /// `PRAGMA integrity_check` did not return `ok`.
    #[error("SQLite integrity check failed: {0}")]
    IntegrityCheckFailed(String),
    /// Unsupported database backend or in-memory SQLite database.
    #[error("unsupported database for SQLite backup: {0}")]
    UnsupportedDatabase(String),
    /// No local or S3 backup destination was configured.
    #[error(
        "no backup destination configured (set {BACKUP_LOCAL_DIR_ENV} or {BACKUP_S3_BUCKET_ENV})"
    )]
    NoSinkConfigured,
    /// Invalid backup object key or path traversal attempt.
    #[error("invalid backup key or path: {0}")]
    InvalidPath(String),
    /// Local filesystem I/O failure.
    #[error("I/O error at '{}': {source}", path.display())]
    Io {
        /// Path involved in the I/O operation.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
    /// S3 HTTP transport or protocol error.
    #[error("S3 storage error: {0}")]
    S3(String),
}

/// Convenience result alias for backup operations.
pub type BackupResult<T> = Result<T, BackupError>;

/// Metadata describing a stored backup artifact in a local directory or S3 bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupObject {
    /// Backup filename (without any S3 bucket/prefix path).
    pub key: String,
    /// Size of the stored artifact in bytes.
    pub size_bytes: u64,
    /// UTC timestamp when the backup snapshot was created.
    pub created_at: Timestamp,
}

/// Storage backend abstraction implemented by local disk and S3-compatible sinks.
#[async_trait]
pub trait BackupSink: Send + Sync + fmt::Debug {
    /// Human-readable sink identifier for logs and run reports (e.g., `local:/data/backups` or `s3://bucket/prefix`).
    fn label(&self) -> String;

    /// Atomically uploads/writes a verified backup artifact under `filename`.
    async fn put(&self, filename: &str, data: &[u8]) -> BackupResult<BackupObject>;

    /// Lists stored backup artifacts sorted newest-first.
    async fn list(&self) -> BackupResult<Vec<BackupObject>>;

    /// Deletes a stored backup artifact by filename/key.
    async fn delete(&self, key: &str) -> BackupResult<()>;
}

/// Formats a canonical backup filename for the given UTC timestamp, unique suffix, and encryption flag.
///
/// Format: `opending-backup-YYYYMMDDTHHMMSSZ-<suffix>.sqlite.gz[.enc]`.
#[must_use]
pub fn format_backup_filename(now: Timestamp, unique_suffix: &str, encrypted: bool) -> String {
    let dt = jiff::tz::TimeZone::UTC.to_datetime(now);
    let ext = if encrypted {
        BACKUP_EXT_ENC
    } else {
        BACKUP_EXT_GZ
    };
    format!(
        "{BACKUP_FILENAME_PREFIX}{:04}{:02}{:02}T{:02}{:02}{:02}Z-{unique_suffix}{ext}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
    )
}

/// Returns `true` if `name` matches OpenDing's canonical backup filename pattern.
#[must_use]
pub fn is_backup_filename(name: &str) -> bool {
    name.starts_with(BACKUP_FILENAME_PREFIX)
        && (name.ends_with(BACKUP_EXT_GZ) || name.ends_with(BACKUP_EXT_ENC))
}

/// Parses the embedded UTC timestamp from a canonical backup filename, if present.
#[must_use]
pub fn parse_backup_filename_timestamp(name: &str) -> Option<Timestamp> {
    let rest = name.strip_prefix(BACKUP_FILENAME_PREFIX)?;
    if rest.len() < 16 {
        return None;
    }
    let stamp = &rest[..16];
    let bytes = stamp.as_bytes();
    if bytes[8] != b'T' || bytes[15] != b'Z' {
        return None;
    }
    let year: i16 = stamp[0..4].parse().ok()?;
    let month: i8 = stamp[4..6].parse().ok()?;
    let day: i8 = stamp[6..8].parse().ok()?;
    let hour: i8 = stamp[9..11].parse().ok()?;
    let minute: i8 = stamp[11..13].parse().ok()?;
    let second: i8 = stamp[13..15].parse().ok()?;

    let dt = jiff::civil::DateTime::new(year, month, day, hour, minute, second, 0).ok()?;
    jiff::tz::TimeZone::UTC.to_timestamp(dt).ok()
}

/// Validates that a backup key is a bare filename with no directory traversal components.
pub(crate) fn validate_backup_key(key: &str) -> BackupResult<()> {
    if key.is_empty()
        || key.contains('/')
        || key.contains('\\')
        || key.contains('\0')
        || key == "."
        || key == ".."
        || key.starts_with('.')
    {
        return Err(BackupError::InvalidPath(format!(
            "backup key '{key}' must be a non-hidden bare filename"
        )));
    }
    Ok(())
}
